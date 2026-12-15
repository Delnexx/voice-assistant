use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock, RwLock};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

/// Process-wide config, published by `main`. The Android DJ bridge is built
/// from a tool call site that has no `&Config`, so it reads this instead of
/// touching `std::env` itself.
static ACTIVE: OnceLock<Config> = OnceLock::new();

/// Live interface/assistant language used by helpers that have no `&Config`
/// handle (tool results, trace labels, notifications).
static RUNTIME_LANGUAGE: OnceLock<RwLock<String>> = OnceLock::new();

fn runtime_language_slot() -> &'static RwLock<String> {
    RUNTIME_LANGUAGE.get_or_init(|| RwLock::new(DEFAULT_LANGUAGE.to_string()))
}

pub fn set_runtime_language(language: &str) {
    if let Ok(mut guard) = runtime_language_slot().write() {
        *guard = normalize_language(language);
    }
}

pub fn language_is_russian() -> bool {
    match RUNTIME_LANGUAGE.get() {
        Some(lock) => lock
            .read()
            .map(|guard| guard.as_str() == "ru-RU")
            .unwrap_or(false),
        None => {
            let raw = std::env::var("JARVIS_LANGUAGE").unwrap_or_default();
            normalize_language(&raw) == "ru-RU"
        }
    }
}

/// Pick a localized string: Russian first when `ru-RU` is active, English
/// otherwise (English is the default).
pub fn tr(ru: &str, en: &str) -> String {
    if language_is_russian() {
        ru.to_string()
    } else {
        en.to_string()
    }
}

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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum IslandMode {
    #[default]
    Always,
    Active,
    Hidden,
}

impl IslandMode {
    pub fn as_str(self) -> &'static str {
        match self {
            IslandMode::Always => "always",
            IslandMode::Active => "active",
            IslandMode::Hidden => "hidden",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SpeechMode {
    #[default]
    Local,
    Api,
}

impl SpeechMode {
    pub fn as_str(self) -> &'static str {
        match self {
            SpeechMode::Local => "local",
            SpeechMode::Api => "api",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LlmProvider {
    #[default]
    Opencode,
    Openai,
    Openrouter,
    Groq,
    Deepseek,
    Gemini,
    Anthropic,
    Ollama,
    Custom,
}

impl LlmProvider {
    pub fn as_str(self) -> &'static str {
        match self {
            LlmProvider::Opencode => "opencode",
            LlmProvider::Openai => "openai",
            LlmProvider::Openrouter => "openrouter",
            LlmProvider::Groq => "groq",
            LlmProvider::Deepseek => "deepseek",
            LlmProvider::Gemini => "gemini",
            LlmProvider::Anthropic => "anthropic",
            LlmProvider::Ollama => "ollama",
            LlmProvider::Custom => "custom",
        }
    }

    pub fn from_id_checked(value: &str) -> Option<Self> {
        match value.trim().to_lowercase().as_str() {
            "opencode" | "opencode_go" | "opencode-go" => Some(LlmProvider::Opencode),
            "openai" => Some(LlmProvider::Openai),
            "openrouter" => Some(LlmProvider::Openrouter),
            "groq" => Some(LlmProvider::Groq),
            "deepseek" => Some(LlmProvider::Deepseek),
            "gemini" | "google" => Some(LlmProvider::Gemini),
            "anthropic" | "claude" => Some(LlmProvider::Anthropic),
            "ollama" | "lmstudio" | "lm_studio" | "local" => Some(LlmProvider::Ollama),
            "custom" => Some(LlmProvider::Custom),
            _ => None,
        }
    }

    pub fn from_id(value: &str) -> Self {
        Self::from_id_checked(value).unwrap_or(LlmProvider::Opencode)
    }

    pub fn default_base_url(self) -> &'static str {
        match self {
            LlmProvider::Opencode => "https://opencode.ai/inference/go",
            LlmProvider::Openai => "https://api.openai.com/v1",
            LlmProvider::Openrouter => "https://openrouter.ai/api/v1",
            LlmProvider::Groq => "https://api.groq.com/openai/v1",
            LlmProvider::Deepseek => "https://api.deepseek.com/v1",
            LlmProvider::Gemini => "https://generativelanguage.googleapis.com/v1beta/openai",
            LlmProvider::Anthropic => "https://api.anthropic.com",
            LlmProvider::Ollama => "http://localhost:11434/v1",
            LlmProvider::Custom => "",
        }
    }

    pub fn needs_api_key(self) -> bool {
        !matches!(self, LlmProvider::Ollama)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LlmSettings {
    pub provider: LlmProvider,
    pub base_url: String,
    pub model: String,
}

impl Default for LlmSettings {
    fn default() -> Self {
        Self {
            provider: LlmProvider::Opencode,
            base_url: LlmProvider::Opencode.default_base_url().to_string(),
            model: "deepseek-v4.1-flash".to_string(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SttSettings {
    pub mode: SpeechMode,
    pub local_model: String,
    pub api_provider: String,
    pub api_base_url: String,
    pub api_model: String,
    pub language: String,
}

impl Default for SttSettings {
    fn default() -> Self {
        Self {
            mode: SpeechMode::Local,
            local_model: "gigaam".to_string(),
            api_provider: "openai".to_string(),
            api_base_url: "https://api.openai.com/v1".to_string(),
            api_model: "gpt-4o-mini-transcribe".to_string(),
            language: "ru".to_string(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TtsSettings {
    pub mode: SpeechMode,
    pub local_engine: String,
    pub local_voice: String,
    pub api_provider: String,
    pub api_base_url: String,
    pub api_model: String,
    pub api_voice: String,
    pub volume: u8,
    /// Speech rate multiplier (0.8..=1.5) for local engines that support it.
    pub speed: f32,
}

impl Default for TtsSettings {
    fn default() -> Self {
        Self {
            mode: SpeechMode::Local,
            local_engine: "supertonic".to_string(),
            local_voice: "M3".to_string(),
            api_provider: "openai".to_string(),
            api_base_url: "https://api.openai.com/v1".to_string(),
            api_model: "gpt-4o-mini-tts".to_string(),
            api_voice: "alloy".to_string(),
            volume: 100,
            speed: 1.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct InputSettings {
    pub input_device: Option<String>,
    pub vad_threshold: f32,
    pub echo_cancellation: bool,
    pub noise_suppression: bool,
    /// `wake` (always-on keyword) or `push_to_talk`.
    pub activation_mode: String,
    pub wake_words: String,
    pub push_to_talk_key: String,
}

impl Default for InputSettings {
    fn default() -> Self {
        Self {
            input_device: None,
            vad_threshold: 0.01,
            echo_cancellation: true,
            noise_suppression: true,
            activation_mode: "wake".to_string(),
            wake_words: "джарвис,jarvis".to_string(),
            push_to_talk_key: "F8".to_string(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ServicesSettings {
    pub vision: bool,
    pub memory: bool,
    pub web_search: bool,
    pub clipboard: bool,
    pub media: bool,
    pub shell: bool,
    /// `confirm` (ask before every command) or `safe` (allow only safe commands).
    pub shell_mode: String,
    /// `auto`, `wigolo`, `duckduckgo`, or `tavily`.
    pub search_mode: String,
}

impl Default for ServicesSettings {
    fn default() -> Self {
        Self {
            vision: true,
            memory: true,
            web_search: true,
            clipboard: true,
            media: true,
            shell: true,
            shell_mode: "safe".to_string(),
            search_mode: "auto".to_string(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PersonalitySettings {
    /// `default`, `concise`, `jarvis`, `friendly`, or `custom`.
    pub preset: String,
    pub custom_prompt: String,
    pub voice_concise: bool,
}

impl Default for PersonalitySettings {
    fn default() -> Self {
        Self {
            preset: "default".to_string(),
            custom_prompt: String::new(),
            voice_concise: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SystemSettings {
    pub start_with_windows: bool,
    pub start_minimized: bool,
    pub close_to_tray: bool,
    pub hotkey: String,
    /// Write STT timing diagnostics to `data/logs/stt.log`.
    pub log_stt: bool,
    /// Write TTS timing diagnostics to `data/logs/tts.log`.
    pub log_tts: bool,
}

impl Default for SystemSettings {
    fn default() -> Self {
        Self {
            start_with_windows: false,
            start_minimized: false,
            close_to_tray: true,
            hotkey: "Ctrl+Shift+Space".to_string(),
            log_stt: false,
            log_tts: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ScenarioAction {
    pub kind: String,
    pub value: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Scenario {
    pub id: String,
    pub name: String,
    pub trigger: String,
    pub enabled: bool,
    pub actions: Vec<ScenarioAction>,
}

/// User-editable settings persisted in `data/settings.json`.
///
/// Secrets are never stored here: API keys live in the DPAPI-protected
/// `data/secrets.dat` store. `.env` remains the default source for every field
/// until the first save, after which this file overlays the environment.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// 0 for legacy files without the newer sections; normalized saves write 1.
    pub schema_version: u32,
    /// Interface and assistant language: `en-US` (default) or `ru-RU`.
    pub language: String,
    pub llm: LlmSettings,
    pub stt: SttSettings,
    pub tts: TtsSettings,
    pub input: InputSettings,
    pub services: ServicesSettings,
    pub personality: PersonalitySettings,
    pub system: SystemSettings,
    pub scenarios: Vec<Scenario>,
    pub barge_mode: BargeMode,
    pub preferred_output_device: Option<String>,
    pub island_mode: IslandMode,
    pub sidebar_collapsed: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            schema_version: 0,
            language: DEFAULT_LANGUAGE.to_string(),
            llm: LlmSettings::default(),
            stt: SttSettings::default(),
            tts: TtsSettings::default(),
            input: InputSettings::default(),
            services: ServicesSettings::default(),
            personality: PersonalitySettings::default(),
            system: SystemSettings::default(),
            scenarios: Vec::new(),
            barge_mode: BargeMode::Classic,
            preferred_output_device: None,
            island_mode: IslandMode::Always,
            sidebar_collapsed: false,
        }
    }
}

impl Settings {
    pub fn path(db_path: &Path) -> PathBuf {
        db_path.with_file_name("settings.json")
    }

    pub fn load(path: &Path) -> Result<Option<Self>> {
        if !path.exists() {
            return Ok(None);
        }
        let raw = std::fs::read_to_string(path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        if raw.trim().is_empty() {
            return Ok(None);
        }
        let settings = serde_json::from_str::<Self>(raw.trim_start_matches('\u{feff}'))
            .with_context(|| format!("failed to parse {}", path.display()))?;
        let legacy = settings.schema_version < 1;
        let mut normalized = settings.normalized();
        if legacy {
            // Keep the legacy marker so apply_settings can preserve
            // environment-derived audio/wake defaults during migration.
            normalized.schema_version = 0;
        }
        Ok(Some(normalized))
    }

    /// Atomic temp-file + rename write. Saves are serialized per process and
    /// every writer uses a unique temp file in the destination directory. The
    /// destination is replaced only after the payload is fully flushed and
    /// synced, so a failed write can never delete the previous settings.
    pub fn save(&self, path: &Path) -> Result<()> {
        static SAVE_LOCK: Mutex<()> = Mutex::new(());
        static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

        let _guard = SAVE_LOCK
            .lock()
            .map_err(|_| anyhow::anyhow!("settings save lock poisoned"))?;
        let settings = self.clone().normalized();
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("failed to create {}", parent.display()))?;
        }

        let file_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("settings.json");
        let sequence = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let temp =
            path.with_file_name(format!("{file_name}.{}.{sequence}.tmp", std::process::id()));
        let payload = serde_json::to_vec_pretty(&settings).context("serialize settings")?;
        let write_result = (|| -> Result<()> {
            let mut file = std::fs::File::create(&temp)
                .with_context(|| format!("failed to create {}", temp.display()))?;
            file.write_all(&payload)
                .with_context(|| format!("failed to write {}", temp.display()))?;
            file.sync_all()
                .with_context(|| format!("failed to sync {}", temp.display()))?;
            drop(file);
            std::fs::rename(&temp, path)
                .with_context(|| format!("failed to store {}", path.display()))?;
            Ok(())
        })();
        if write_result.is_err() {
            let _ = std::fs::remove_file(&temp);
        }
        write_result
    }

    pub fn normalized(mut self) -> Self {
        self.schema_version = 1;
        self.language = normalize_language(&self.language);
        self.llm.base_url = self.llm.base_url.trim().to_string();
        self.llm.model = self.llm.model.trim().to_string();
        self.stt.local_model = match self.stt.local_model.trim().to_lowercase().as_str() {
            "parakeet" | "parakeet-tdt" | "nemo" => "parakeet".to_string(),
            "qwen" | "qwen3-asr" => "qwen".to_string(),
            _ => "gigaam".to_string(),
        };
        self.stt.api_provider = match self.stt.api_provider.trim().to_lowercase().as_str() {
            "groq" => "groq".to_string(),
            "custom" => "custom".to_string(),
            _ => "openai".to_string(),
        };
        self.stt.api_base_url = self
            .stt
            .api_base_url
            .trim()
            .trim_end_matches('/')
            .to_string();
        self.stt.api_model = self.stt.api_model.trim().to_string();
        self.stt.language = self.stt.language.trim().to_lowercase();
        self.tts.local_engine = match self.tts.local_engine.trim().to_lowercase().as_str() {
            "silero" => "silero".to_string(),
            "piper" => "piper".to_string(),
            _ => "supertonic".to_string(),
        };
        self.tts.local_voice = match self.tts.local_engine.as_str() {
            "silero" => {
                let voice = self.tts.local_voice.trim().to_lowercase();
                if ["baya", "aidar", "kseniya", "xenia", "eugene"].contains(&voice.as_str()) {
                    voice
                } else {
                    "baya".to_string()
                }
            }
            "piper" => {
                if self.tts.local_voice.trim().is_empty() {
                    "irina".to_string()
                } else {
                    self.tts.local_voice.trim().to_string()
                }
            }
            _ => {
                let voice = self.tts.local_voice.trim().to_uppercase();
                if ["M1", "M2", "M3", "M4", "M5"].contains(&voice.as_str()) {
                    voice
                } else {
                    "M3".to_string()
                }
            }
        };
        self.tts.api_provider = match self.tts.api_provider.trim().to_lowercase().as_str() {
            "elevenlabs" => "elevenlabs".to_string(),
            "custom" => "custom".to_string(),
            _ => "openai".to_string(),
        };
        self.tts.api_base_url = self
            .tts
            .api_base_url
            .trim()
            .trim_end_matches('/')
            .to_string();
        self.tts.api_model = self.tts.api_model.trim().to_string();
        self.tts.api_voice = self.tts.api_voice.trim().to_string();
        self.tts.volume = self.tts.volume.min(100);
        self.tts.speed = if self.tts.speed.is_finite() {
            self.tts.speed.clamp(0.8, 1.5)
        } else {
            1.0
        };

        self.input.input_device = self
            .input
            .input_device
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        self.input.vad_threshold = if self.input.vad_threshold.is_finite() {
            self.input.vad_threshold.clamp(0.001, 0.05)
        } else {
            0.01
        };
        self.input.activation_mode = match self.input.activation_mode.trim().to_lowercase().as_str()
        {
            "push_to_talk" | "ptt" => "push_to_talk".to_string(),
            _ => "wake".to_string(),
        };
        self.input.wake_words = self.input.wake_words.trim().to_string();
        if self.input.wake_words.is_empty() {
            self.input.wake_words = "джарвис,jarvis".to_string();
        }
        self.input.push_to_talk_key = self.input.push_to_talk_key.trim().to_string();
        if self.input.push_to_talk_key.is_empty() {
            self.input.push_to_talk_key = "F8".to_string();
        }

        self.services.shell_mode = match self.services.shell_mode.trim().to_lowercase().as_str() {
            "confirm" | "ask" => "confirm".to_string(),
            _ => "safe".to_string(),
        };
        self.services.search_mode = match self.services.search_mode.trim().to_lowercase().as_str() {
            "duckduckgo" | "ddg" => "duckduckgo".to_string(),
            "tavily" => "tavily".to_string(),
            "wigolo" => "wigolo".to_string(),
            _ => "auto".to_string(),
        };

        self.personality.preset = match self.personality.preset.trim().to_lowercase().as_str() {
            "concise" => "concise".to_string(),
            "jarvis" => "jarvis".to_string(),
            "friendly" => "friendly".to_string(),
            "custom" => "custom".to_string(),
            _ => "default".to_string(),
        };
        self.personality.custom_prompt = self
            .personality
            .custom_prompt
            .trim()
            .chars()
            .take(12_000)
            .collect();

        self.system.hotkey = self.system.hotkey.trim().to_string();
        if self.system.hotkey.is_empty() {
            self.system.hotkey = "Ctrl+Shift+Space".to_string();
        }

        self.scenarios.truncate(50);
        for (index, scenario) in self.scenarios.iter_mut().enumerate() {
            scenario.id = scenario.id.trim().to_string();
            if scenario.id.is_empty() {
                scenario.id = format!("scenario-{}", index + 1);
            }
            scenario.name = scenario.name.trim().chars().take(120).collect();
            scenario.trigger = scenario.trigger.trim().chars().take(240).collect();
            if scenario.name.is_empty() {
                scenario.name = if scenario.trigger.is_empty() {
                    format!("Сценарий {}", index + 1)
                } else {
                    scenario.trigger.clone()
                };
            }
            scenario
                .actions
                .retain(|action| !action.kind.trim().is_empty());
            scenario.actions.truncate(12);
            for action in &mut scenario.actions {
                action.kind = action.kind.trim().to_lowercase();
                action.value = action.value.trim().chars().take(500).collect();
            }
        }

        if self
            .preferred_output_device
            .as_deref()
            .is_some_and(|value| value.trim().is_empty())
        {
            self.preferred_output_device = None;
        }
        self
    }

    pub fn from_config(cfg: &Config) -> Self {
        let local_voice = match cfg.tts_engine.as_str() {
            "silero" => cfg.silero_speaker.clone(),
            "piper" => "irina".to_string(),
            _ => cfg.supertonic_voice.clone(),
        };
        let mut system = cfg.app_settings.system.clone();
        system.log_stt = cfg.log_stt;
        system.log_tts = cfg.log_tts;
        Self {
            schema_version: 1,
            language: normalize_language(&cfg.language),
            llm: LlmSettings {
                provider: cfg.llm_provider,
                base_url: cfg.base_url.clone(),
                model: cfg.model.clone(),
            },
            stt: SttSettings {
                mode: cfg.stt_mode,
                local_model: if cfg.stt_engine == "parakeet" {
                    "parakeet".to_string()
                } else if is_gigaam_model(&cfg.stt_engine) {
                    "gigaam".to_string()
                } else {
                    "qwen".to_string()
                },
                api_provider: cfg.stt_api_provider.clone(),
                api_base_url: cfg.stt_api_base_url.clone(),
                api_model: cfg.stt_api_model.clone(),
                language: if cfg.stt_mode == SpeechMode::Local {
                    cfg.gigaam_language.clone()
                } else {
                    cfg.stt_api_language.clone()
                },
            },
            tts: TtsSettings {
                mode: cfg.tts_mode,
                local_engine: cfg.tts_engine.clone(),
                local_voice,
                api_provider: cfg.tts_api_provider.clone(),
                api_base_url: cfg.tts_api_base_url.clone(),
                api_model: cfg.tts_api_model.clone(),
                api_voice: cfg.tts_api_voice.clone(),
                volume: tts_percent(cfg.tts_volume),
                speed: cfg
                    .supertonic_speed
                    .trim()
                    .parse::<f32>()
                    .ok()
                    .filter(|value| value.is_finite())
                    .unwrap_or(1.0)
                    .clamp(0.8, 1.5),
            },
            input: InputSettings {
                input_device: cfg.input_device.clone(),
                vad_threshold: cfg.wake_min_rms.clamp(0.001, 0.05),
                echo_cancellation: cfg.aec_enabled,
                noise_suppression: cfg.noise_suppression,
                activation_mode: cfg.activation_mode.clone(),
                wake_words: if cfg.wake_words.is_empty() {
                    "джарвис,jarvis".to_string()
                } else {
                    cfg.wake_words.join(", ")
                },
                push_to_talk_key: cfg.push_to_talk_key.clone(),
            },
            services: cfg.app_settings.services.clone(),
            personality: cfg.app_settings.personality.clone(),
            system,
            scenarios: cfg.app_settings.scenarios.clone(),
            barge_mode: cfg.voice_barge_mode,
            preferred_output_device: cfg.preferred_output_device.clone(),
            island_mode: cfg.island_mode,
            sidebar_collapsed: cfg.sidebar_collapsed,
        }
        .normalized()
    }
}

fn tts_percent(volume: f32) -> u8 {
    if volume.is_finite() {
        (volume.clamp(0.0, 1.0) * 100.0).round() as u8
    } else {
        100
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum KeyUse {
    Llm,
    Stt,
    Tts,
}

fn llm_provider_secret_name(provider: LlmProvider) -> Option<&'static str> {
    match provider {
        LlmProvider::Opencode => Some(crate::secrets::OPENCODE_API_KEY),
        LlmProvider::Openai => Some(crate::secrets::OPENAI_API_KEY),
        LlmProvider::Openrouter => Some(crate::secrets::OPENROUTER_API_KEY),
        LlmProvider::Groq => Some(crate::secrets::GROQ_API_KEY),
        LlmProvider::Deepseek => Some(crate::secrets::DEEPSEEK_API_KEY),
        LlmProvider::Gemini => Some(crate::secrets::GEMINI_API_KEY),
        LlmProvider::Anthropic => Some(crate::secrets::ANTHROPIC_API_KEY),
        LlmProvider::Ollama => None,
        LlmProvider::Custom => Some(crate::secrets::CUSTOM_LLM_API_KEY),
    }
}

fn llm_provider_env_names(provider: LlmProvider, active: LlmProvider) -> Vec<&'static str> {
    let mut names: Vec<&'static str> = match provider {
        LlmProvider::Opencode => {
            if provider == active {
                vec!["LLM_API_KEY", "OPENCODE_API_KEY"]
            } else {
                vec!["OPENCODE_API_KEY"]
            }
        }
        LlmProvider::Openai => vec!["OPENAI_API_KEY"],
        LlmProvider::Openrouter => vec!["OPENROUTER_API_KEY"],
        LlmProvider::Groq => vec!["GROQ_API_KEY"],
        LlmProvider::Deepseek => vec!["DEEPSEEK_API_KEY"],
        LlmProvider::Gemini => vec!["GEMINI_API_KEY", "GOOGLE_API_KEY"],
        LlmProvider::Anthropic => vec!["ANTHROPIC_API_KEY"],
        LlmProvider::Ollama => Vec::new(),
        LlmProvider::Custom => vec!["CUSTOM_LLM_API_KEY"],
    };
    if provider == active
        && !names.contains(&"LLM_API_KEY")
        && !matches!(provider, LlmProvider::Ollama)
    {
        names.push("LLM_API_KEY");
    }
    names
}

fn parse_speech_mode(raw: Option<&str>) -> SpeechMode {
    match raw.map(str::trim).filter(|value| !value.is_empty()) {
        Some(value) if value.eq_ignore_ascii_case("api") => SpeechMode::Api,
        _ => SpeechMode::Local,
    }
}

/// Default interface/assistant language. English (American) is canonical;
/// Russian remains a selectable locale.
pub const DEFAULT_LANGUAGE: &str = "en-US";

/// Normalize a language tag to one of the supported locales.
pub fn normalize_language(raw: &str) -> String {
    let value = raw.trim().to_lowercase().replace('_', "-");
    if value == "ru" || value == "ru-ru" || value.starts_with("ru-") {
        "ru-RU".to_string()
    } else {
        DEFAULT_LANGUAGE.to_string()
    }
}

fn parse_island_mode(raw: Option<&str>) -> IslandMode {
    match raw.map(str::trim).map(str::to_lowercase).as_deref() {
        Some("active") => IslandMode::Active,
        Some("hidden") => IslandMode::Hidden,
        _ => IslandMode::Always,
    }
}

fn parse_stt_provider(raw: Option<&str>) -> String {
    match raw.map(str::trim).map(str::to_lowercase).as_deref() {
        Some("groq") => "groq".to_string(),
        Some("custom") => "custom".to_string(),
        _ => "openai".to_string(),
    }
}

fn parse_tts_provider(raw: Option<&str>) -> String {
    match raw.map(str::trim).map(str::to_lowercase).as_deref() {
        Some("elevenlabs") => "elevenlabs".to_string(),
        Some("custom") => "custom".to_string(),
        _ => "openai".to_string(),
    }
}

fn normalize_stt_api_base(raw: Option<&str>, default: &str) -> String {
    raw.map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(default)
        .trim_end_matches('/')
        .to_string()
}

fn normalize_tts_api_base(raw: Option<&str>, default: &str) -> String {
    normalize_stt_api_base(raw, default)
}

/// Resolve `LLM_PROVIDER` from an optional raw value. An explicit non-empty
/// provider always wins; the base URL is only used when the variable is unset,
/// empty, or not recognized.
pub fn resolve_llm_provider(raw_provider: Option<&str>, base_url: &str) -> LlmProvider {
    raw_provider
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .and_then(LlmProvider::from_id_checked)
        .unwrap_or_else(|| infer_llm_provider(base_url))
}

fn is_gigaam_model(value: &str) -> bool {
    matches!(
        value.trim().to_lowercase().as_str(),
        "gigaam" | "gigaam_v4" | "gigaam-v4" | "gigaam4"
    )
}

fn resolve_vision_api_key(explicit: Option<&str>, llm_key: &str) -> String {
    explicit
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(llm_key)
        .to_string()
}

fn resolve_parakeet_dir(
    current: PathBuf,
    packaged: PathBuf,
    packaged_exists: bool,
    env_explicit: bool,
) -> PathBuf {
    if packaged_exists || !env_explicit {
        packaged
    } else {
        current
    }
}

pub fn infer_llm_provider(base_url: &str) -> LlmProvider {
    let lower = base_url.to_lowercase();
    if lower.contains("anthropic") {
        LlmProvider::Anthropic
    } else if lower.contains("openrouter") {
        LlmProvider::Openrouter
    } else if lower.contains("groq") {
        LlmProvider::Groq
    } else if lower.contains("deepseek") {
        LlmProvider::Deepseek
    } else if lower.contains("generativelanguage.googleapis.com") {
        LlmProvider::Gemini
    } else if lower.contains("api.openai.com") {
        LlmProvider::Openai
    } else if lower.contains("localhost") || lower.contains("127.0.0.1") {
        LlmProvider::Ollama
    } else if lower.contains("opencode") {
        LlmProvider::Opencode
    } else {
        LlmProvider::Custom
    }
}

#[derive(Clone)]
pub struct Config {
    pub language: String,
    pub api_key: String,
    pub llm_provider: LlmProvider,
    pub base_url: String,
    pub model: String,
    pub app_settings: Settings,
    pub settings_path: PathBuf,
    pub vision_url: String,
    pub vision_api_key: String,
    pub vision_model: String,
    pub max_tokens: u32,
    pub temperature: f64,
    pub reasoning_effort: Option<String>,
    pub stt_engine: String,
    pub stt_mode: SpeechMode,
    pub stt_api_provider: String,
    pub stt_api_base_url: String,
    pub stt_api_model: String,
    pub stt_api_language: String,
    pub stt_api_key: String,
    pub stt_fallback_qwen: bool,
    pub gigaam_bin: PathBuf,
    pub gigaam_model: PathBuf,
    pub gigaam_threads: i32,
    pub gigaam_language: String,
    pub parakeet_dir: PathBuf,
    pub parakeet_threads: i32,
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
    pub noise_suppression: bool,
    pub activation_mode: String,
    pub push_to_talk_key: String,
    pub voice_barge_mode: BargeMode,
    pub barge_warmup_ms: u64,
    pub realtime_barge_in: bool,
    pub barge_speech_trigger_ms: u64,
    pub wake_words: Vec<String>,
    pub wake_beep: bool,
    pub debug: bool,
    pub wake_debug: bool,
    pub log_stt: bool,
    pub log_tts: bool,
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
    pub wigolo_url: String,
    pub wigolo_bin: Option<String>,
    pub piper_length: String,
    pub piper_silence: String,
    pub tts_engine: String,
    pub tts_mode: SpeechMode,
    pub tts_api_provider: String,
    pub tts_api_base_url: String,
    pub tts_api_model: String,
    pub tts_api_voice: String,
    pub tts_api_key: String,
    pub preferred_output_device: Option<String>,
    pub island_mode: IslandMode,
    pub sidebar_collapsed: bool,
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
        let env_base_url = pick_string(
            llm_url.as_deref(),
            opencode_url.as_deref(),
            LlmProvider::Opencode.default_base_url(),
        );
        let llm_provider =
            resolve_llm_provider(std::env::var("LLM_PROVIDER").ok().as_deref(), &env_base_url);
        let base_url = pick_string(
            llm_url.as_deref(),
            opencode_url.as_deref(),
            llm_provider.default_base_url(),
        );
        let model =
            std::env::var("JARVIS_MODEL").unwrap_or_else(|_| "deepseek-v4.1-flash".to_string());
        let db_path = env_path("JARVIS_DB_PATH", "data/jarvis.db");
        let settings_path = Settings::path(&db_path);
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

        let settings_path_for_load = settings_path.clone();
        let db_path_for_settings = db_path.clone();
        let language = normalize_language(
            &std::env::var("JARVIS_LANGUAGE").unwrap_or_else(|_| DEFAULT_LANGUAGE.to_string()),
        );
        let mut cfg = Config {
            language,
            api_key,
            llm_provider,
            base_url: base_url.trim_end_matches('/').to_string(),
            model,
            app_settings: Settings::default(),
            settings_path,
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
            stt_mode: parse_speech_mode(std::env::var("STT_MODE").ok().as_deref()),
            stt_api_provider: parse_stt_provider(std::env::var("STT_API_PROVIDER").ok().as_deref()),
            stt_api_base_url: normalize_stt_api_base(
                std::env::var("STT_API_URL").ok().as_deref(),
                "https://api.openai.com/v1",
            ),
            stt_api_model: std::env::var("STT_API_MODEL")
                .ok()
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| "gpt-4o-mini-transcribe".to_string()),
            stt_api_language: std::env::var("STT_API_LANGUAGE")
                .ok()
                .map(|value| value.trim().to_lowercase())
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| "ru".to_string()),
            stt_api_key: String::new(),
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
            parakeet_dir: env_path("PARAKEET_DIR", "models/stt/parakeet-tdt-0.6b-v3-int8"),
            parakeet_threads: env_i32("PARAKEET_THREADS", 8),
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
            noise_suppression: env_bool("NOISE_SUPPRESSION", true),
            activation_mode: match std::env::var("VOICE_ACTIVATION")
                .unwrap_or_else(|_| "wake".to_string())
                .trim()
                .to_lowercase()
                .as_str()
            {
                "push_to_talk" | "ptt" => "push_to_talk".to_string(),
                _ => "wake".to_string(),
            },
            push_to_talk_key: std::env::var("PUSH_TO_TALK_KEY")
                .ok()
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| "F8".to_string()),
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
            log_stt: env_bool("JARVIS_LOG_STT", false),
            log_tts: env_bool("JARVIS_LOG_TTS", false),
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
            db_path,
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
            wigolo_url: std::env::var("WIGOLO_URL")
                .ok()
                .map(|value| value.trim().trim_end_matches('/').to_string())
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| "http://127.0.0.1:3333".to_string()),
            wigolo_bin: std::env::var("WIGOLO_BIN")
                .ok()
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty()),
            piper_length: std::env::var("PIPER_LENGTH_SCALE")
                .unwrap_or_else(|_| "0.85".to_string()),
            piper_silence: std::env::var("PIPER_SENTENCE_SILENCE")
                .unwrap_or_else(|_| "0.05".to_string()),
            tts_engine: std::env::var("TTS_ENGINE")
                .unwrap_or_else(|_| "supertonic".to_string())
                .trim()
                .to_lowercase(),
            tts_mode: parse_speech_mode(std::env::var("TTS_MODE").ok().as_deref()),
            tts_api_provider: parse_tts_provider(std::env::var("TTS_API_PROVIDER").ok().as_deref()),
            tts_api_base_url: normalize_tts_api_base(
                std::env::var("TTS_API_URL").ok().as_deref(),
                "https://api.openai.com/v1",
            ),
            tts_api_model: std::env::var("TTS_API_MODEL")
                .ok()
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| "gpt-4o-mini-tts".to_string()),
            tts_api_voice: std::env::var("TTS_API_VOICE")
                .ok()
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| "alloy".to_string()),
            tts_api_key: String::new(),
            preferred_output_device: std::env::var("JARVIS_OUTPUT_DEVICE")
                .ok()
                .filter(|value| !value.trim().is_empty()),
            island_mode: parse_island_mode(std::env::var("ISLAND_MODE").ok().as_deref()),
            sidebar_collapsed: env_bool("SIDEBAR_COLLAPSED", false),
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
        };

        cfg.app_settings = Settings::from_config(&cfg);
        match Settings::load(&settings_path_for_load) {
            Ok(Some(settings)) => cfg.apply_settings(&settings),
            Ok(None) => cfg.refresh_provider_keys(),
            Err(err) => {
                eprintln!("settings: {err:#}; using .env defaults");
                cfg.refresh_provider_keys();
            }
        }
        // Keep the store path consistent with the effective database path.
        cfg.settings_path = Settings::path(&db_path_for_settings);
        crate::logs::configure(cfg.log_stt, cfg.log_tts);
        set_runtime_language(&cfg.language);
        Ok(cfg)
    }

    /// Apply persisted user settings on top of environment defaults and
    /// re-resolve the provider keys from DPAPI. Safe to call at runtime after a
    /// settings change.
    pub fn apply_settings(&mut self, settings: &Settings) {
        let legacy = settings.schema_version < 1;
        let mut settings = settings.clone().normalized();
        if legacy {
            // Older settings.json files predate the Input/System sections;
            // keep environment-derived audio/wake settings instead of
            // overwriting them with struct defaults on first launch.
            settings.input.input_device = self.input_device.clone();
            settings.input.vad_threshold = self.wake_min_rms.clamp(0.001, 0.05);
            settings.input.echo_cancellation = self.aec_enabled;
            settings.input.noise_suppression = self.noise_suppression;
            settings.input.activation_mode = self.activation_mode.clone();
            settings.input.wake_words = if self.wake_words.is_empty() {
                "джарвис,jarvis".to_string()
            } else {
                self.wake_words.join(", ")
            };
            settings.input.push_to_talk_key = self.push_to_talk_key.clone();
            settings.system.log_stt = self.log_stt;
            settings.system.log_tts = self.log_tts;
            settings = settings.normalized();
        }
        self.app_settings = settings.clone();
        self.log_stt = settings.system.log_stt;
        self.log_tts = settings.system.log_tts;
        crate::logs::configure(self.log_stt, self.log_tts);
        self.llm_provider = settings.llm.provider;
        let base_url = if settings.llm.base_url.trim().is_empty() {
            settings.llm.provider.default_base_url().to_string()
        } else {
            settings.llm.base_url.trim_end_matches('/').to_string()
        };
        self.base_url = base_url;
        if settings.llm.provider == LlmProvider::Custom {
            // An explicitly empty custom model must clear the previous model
            // instead of silently keeping a provider that is no longer active.
            self.model = settings.llm.model.trim().to_string();
        } else if !settings.llm.model.trim().is_empty() {
            self.model = settings.llm.model.trim().to_string();
        }

        self.stt_mode = settings.stt.mode;
        self.stt_engine = settings.stt.local_model.clone();
        self.stt_api_provider = settings.stt.api_provider.clone();
        self.stt_api_base_url = if settings.stt.api_base_url.trim().is_empty() {
            "https://api.openai.com/v1".to_string()
        } else {
            settings.stt.api_base_url.trim_end_matches('/').to_string()
        };
        self.stt_api_model = if settings.stt.api_model.trim().is_empty() {
            "gpt-4o-mini-transcribe".to_string()
        } else {
            settings.stt.api_model.trim().to_string()
        };
        self.stt_api_language = if settings.stt.language.trim().is_empty() {
            "ru".to_string()
        } else {
            settings.stt.language.trim().to_lowercase()
        };
        self.gigaam_language = self.stt_api_language.clone();

        self.tts_mode = settings.tts.mode;
        self.tts_engine = settings.tts.local_engine.clone();
        self.tts_api_provider = settings.tts.api_provider.clone();
        self.tts_api_base_url = if settings.tts.api_base_url.trim().is_empty() {
            "https://api.openai.com/v1".to_string()
        } else {
            settings.tts.api_base_url.trim_end_matches('/').to_string()
        };
        self.tts_api_model = if settings.tts.api_model.trim().is_empty() {
            "gpt-4o-mini-tts".to_string()
        } else {
            settings.tts.api_model.trim().to_string()
        };
        self.tts_api_voice = if settings.tts.api_voice.trim().is_empty() {
            "alloy".to_string()
        } else {
            settings.tts.api_voice.trim().to_string()
        };
        self.tts_volume = settings.tts.volume as f32 / 100.0;
        self.supertonic_speed = format!("{:.2}", settings.tts.speed);
        self.piper_length = format!("{:.2}", 0.85 / settings.tts.speed);
        match self.tts_engine.as_str() {
            "silero" => self.silero_speaker = settings.tts.local_voice.clone(),
            "piper" => {}
            _ => self.supertonic_voice = settings.tts.local_voice.to_uppercase(),
        }

        self.input_device = settings.input.input_device.clone();
        self.wake_min_rms = settings.input.vad_threshold.clamp(0.001, 0.05);
        self.aec_enabled = settings.input.echo_cancellation;
        self.noise_suppression = settings.input.noise_suppression;
        self.activation_mode = settings.input.activation_mode.clone();
        self.push_to_talk_key = settings.input.push_to_talk_key.clone();
        let wake_words = parse_wake_words(&settings.input.wake_words);
        if !wake_words.is_empty() {
            self.wake_words = wake_words;
        }

        self.voice_barge_mode = settings.barge_mode;
        self.realtime_barge_in = settings.barge_mode == BargeMode::Live;
        self.preferred_output_device = settings.preferred_output_device.clone();
        self.island_mode = settings.island_mode;
        self.sidebar_collapsed = settings.sidebar_collapsed;
        self.language = settings.language.clone();
        set_runtime_language(&self.language);

        self.refresh_model_paths();
        self.refresh_provider_keys();
    }

    fn refresh_model_paths(&mut self) {
        let gigaam = model_dir("stt").join("gigaam/gigaam-v4-rnnt-q8_0.gguf");
        if gigaam.exists() {
            self.gigaam_model = gigaam;
        }
        let parakeet = model_dir("stt").join("parakeet-tdt-0.6b-v3-int8");
        let parakeet_exists = crate::models::parakeet_ready(&parakeet);
        let parakeet_explicit = std::env::var("PARAKEET_DIR")
            .ok()
            .is_some_and(|value| !value.trim().is_empty());
        self.parakeet_dir = resolve_parakeet_dir(
            self.parakeet_dir.clone(),
            parakeet,
            parakeet_exists,
            parakeet_explicit,
        );
        let piper_ru = model_dir("tts").join("piper/ru_RU-irina-medium.onnx");
        if piper_ru.exists() {
            self.piper_voice = piper_ru;
        }
        let piper_en = model_dir("tts").join("piper/en_US-lessac-medium.onnx");
        if piper_en.exists() {
            self.piper_voice_en = piper_en;
        }
    }

    fn refresh_provider_keys(&mut self) {
        self.api_key = self.provider_key(self.llm_provider.as_str(), KeyUse::Llm);
        self.stt_api_key = self.provider_key(&self.stt_api_provider, KeyUse::Stt);
        self.tts_api_key = self.provider_key(&self.tts_api_provider, KeyUse::Tts);
        let explicit_vision = std::env::var("VISION_API_KEY").ok();
        self.vision_api_key =
            resolve_vision_api_key(explicit_vision.as_deref(), self.api_key.as_str());
    }

    fn provider_key(&self, provider: &str, usage: KeyUse) -> String {
        let secret_name = match (usage, provider) {
            (KeyUse::Llm, "opencode") => crate::secrets::OPENCODE_API_KEY,
            (_, "openai") => crate::secrets::OPENAI_API_KEY,
            (KeyUse::Llm, "openrouter") => crate::secrets::OPENROUTER_API_KEY,
            (_, "groq") => crate::secrets::GROQ_API_KEY,
            (KeyUse::Llm, "deepseek") => crate::secrets::DEEPSEEK_API_KEY,
            (KeyUse::Llm, "gemini") => crate::secrets::GEMINI_API_KEY,
            (KeyUse::Llm, "anthropic") => crate::secrets::ANTHROPIC_API_KEY,
            (KeyUse::Tts, "elevenlabs") => crate::secrets::ELEVENLABS_API_KEY,
            (KeyUse::Llm, "custom") => crate::secrets::CUSTOM_LLM_API_KEY,
            (KeyUse::Stt, "custom") => crate::secrets::CUSTOM_STT_API_KEY,
            (KeyUse::Tts, "custom") => crate::secrets::CUSTOM_TTS_API_KEY,
            (_, "ollama") => return String::new(),
            _ => "",
        };
        let stored = crate::secrets::get(&self.db_path, secret_name);
        if let Some(value) = stored {
            return value;
        }
        let env_names: Vec<&str> = match usage {
            KeyUse::Llm => LlmProvider::from_id_checked(provider)
                .map(|provider| llm_provider_env_names(provider, self.llm_provider))
                .unwrap_or_default(),
            KeyUse::Stt => match provider {
                "openai" => vec!["OPENAI_API_KEY"],
                "groq" => vec!["GROQ_API_KEY"],
                "custom" => vec!["CUSTOM_STT_API_KEY"],
                _ => Vec::new(),
            },
            KeyUse::Tts => match provider {
                "openai" => vec!["OPENAI_API_KEY"],
                "elevenlabs" => vec!["ELEVENLABS_API_KEY"],
                "custom" => vec!["CUSTOM_TTS_API_KEY"],
                _ => Vec::new(),
            },
        };
        env_names
            .iter()
            .filter_map(|name| std::env::var(name).ok())
            .find(|value| !value.trim().is_empty())
            .map(|value| value.trim().to_string())
            .unwrap_or_default()
    }

    /// Resolve the provider key and where it came from (`app`, `env`, `local`,
    /// or `none`). Used by the model picker to auto-detect every provider that
    /// has a usable key instead of only the currently selected one.
    pub fn llm_provider_key_info(&self, provider: LlmProvider) -> (String, &'static str) {
        if provider == LlmProvider::Ollama {
            return (String::new(), "local");
        }
        if let Some(secret_name) = llm_provider_secret_name(provider)
            && let Some(value) = crate::secrets::get(&self.db_path, secret_name)
        {
            return (value, "app");
        }
        let env_names = llm_provider_env_names(provider, self.llm_provider);
        for name in env_names {
            if let Ok(value) = std::env::var(name) {
                let trimmed = value.trim();
                if !trimmed.is_empty() {
                    return (trimmed.to_string(), "env");
                }
            }
        }
        (String::new(), "none")
    }

    pub fn llm_provider_api_key(&self, provider: LlmProvider) -> String {
        self.llm_provider_key_info(provider).0
    }

    pub fn stt_provider_api_key(&self, provider: &str) -> String {
        self.provider_key(provider, KeyUse::Stt)
    }

    pub fn tts_provider_api_key(&self, provider: &str) -> String {
        self.provider_key(provider, KeyUse::Tts)
    }

    pub fn chat_url(&self) -> String {
        llm_chat_url(self.llm_provider, &self.base_url)
    }

    pub fn anthropic_messages_url(&self) -> String {
        anthropic_messages_url(&self.base_url)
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
        let language_line = format!("JARVIS_LANGUAGE={}", self.language);
        let stored_brightdata =
            crate::secrets::get(&self.db_path, crate::secrets::BRIGHTDATA_API_KEY);
        let tavily = self.tavily_api_key.as_deref().or(stored_tavily.as_deref());
        let brightdata = self
            .brightdata_api_key
            .as_deref()
            .or(stored_brightdata.as_deref());
        let opencode_key = self.provider_key("opencode", KeyUse::Llm);
        let openai_key = self.provider_key("openai", KeyUse::Llm);
        let openrouter_key = self.provider_key("openrouter", KeyUse::Llm);
        let groq_key = self.provider_key("groq", KeyUse::Llm);
        let deepseek_key = self.provider_key("deepseek", KeyUse::Llm);
        let gemini_key = self.provider_key("gemini", KeyUse::Llm);
        let anthropic_key = self.provider_key("anthropic", KeyUse::Llm);
        let elevenlabs_key = self.provider_key("elevenlabs", KeyUse::Tts);
        let custom_llm_key = self.provider_key("custom", KeyUse::Llm);
        let custom_stt_key = self.provider_key("custom", KeyUse::Stt);
        let custom_tts_key = self.provider_key("custom", KeyUse::Tts);
        vec![
            language_line,
            format!("JARVIS_MODEL={}", self.model),
            format!("LLM_PROVIDER={}", self.llm_provider.as_str()),
            format!("LLM_URL={}", self.base_url),
            format!("SETTINGS_FILE={}", self.settings_path.display()),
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
            format!("WIGOLO_URL={}", self.wigolo_url),
            format!("WIGOLO_BIN={}", option_or_unset(self.wigolo_bin.as_deref())),
            format!("LLM_TEMPERATURE={}", self.temperature),
            format!(
                "LLM_REASONING_EFFORT={}",
                self.reasoning_effort.as_deref().unwrap_or("<omitted>")
            ),
            format!("STT_ENGINE={}", self.stt_engine),
            format!("STT_MODE={}", self.stt_mode.as_str()),
            format!("STT_API_PROVIDER={}", self.stt_api_provider),
            format!("STT_API_URL={}", self.stt_api_base_url),
            format!("STT_API_MODEL={}", self.stt_api_model),
            format!("STT_API_LANGUAGE={}", self.stt_api_language),
            format!("STT_FALLBACK_QWEN={}", self.stt_fallback_qwen),
            format!("GIGAAM_BIN={}", self.gigaam_bin.display()),
            format!("GIGAAM_MODEL={}", self.gigaam_model.display()),
            format!("GIGAAM_THREADS={}", self.gigaam_threads),
            format!("GIGAAM_LANGUAGE={}", self.gigaam_language),
            format!("PARAKEET_DIR={}", self.parakeet_dir.display()),
            format!("PARAKEET_THREADS={}", self.parakeet_threads),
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
            format!("TTS_MODE={}", self.tts_mode.as_str()),
            format!("TTS_API_PROVIDER={}", self.tts_api_provider),
            format!("TTS_API_URL={}", self.tts_api_base_url),
            format!("TTS_API_MODEL={}", self.tts_api_model),
            format!("TTS_API_VOICE={}", self.tts_api_voice),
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
            format!("ISLAND_MODE={}", self.island_mode.as_str()),
            format!(
                "JARVIS_OUTPUT_DEVICE={}",
                option_or_unset(self.preferred_output_device.as_deref())
            ),
            format!("SIDEBAR_COLLAPSED={}", self.sidebar_collapsed),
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
            format!("JARVIS_LOG_STT={}", self.log_stt),
            format!("JARVIS_LOG_TTS={}", self.log_tts),
            format!("ADB_BIN={}", self.adb_bin),
            secret_line("ADB_SERIAL", self.adb_serial.as_deref()),
            secret_line("LLM_API_KEY", Some(self.api_key.as_str())),
            secret_line("LLM_OPENCODE_API_KEY", Some(opencode_key.as_str())),
            secret_line("OPENAI_API_KEY", Some(openai_key.as_str())),
            secret_line("OPENROUTER_API_KEY", Some(openrouter_key.as_str())),
            secret_line("GROQ_API_KEY", Some(groq_key.as_str())),
            secret_line("DEEPSEEK_API_KEY", Some(deepseek_key.as_str())),
            secret_line("GEMINI_API_KEY", Some(gemini_key.as_str())),
            secret_line("ANTHROPIC_API_KEY", Some(anthropic_key.as_str())),
            secret_line("ELEVENLABS_API_KEY", Some(elevenlabs_key.as_str())),
            secret_line("CUSTOM_LLM_API_KEY", Some(custom_llm_key.as_str())),
            secret_line("CUSTOM_STT_API_KEY", Some(custom_stt_key.as_str())),
            secret_line("CUSTOM_TTS_API_KEY", Some(custom_tts_key.as_str())),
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

/// Chat-completions URL for the selected provider. Anthropic uses its native
/// Messages API and has a separate builder.
pub fn llm_chat_url(provider: LlmProvider, base: &str) -> String {
    if provider == LlmProvider::Anthropic {
        return anthropic_messages_url(base);
    }
    let base = base.trim_end_matches('/');
    if base.is_empty() {
        return llm_chat_url(provider, provider.default_base_url());
    }
    let lower = base.to_ascii_lowercase();
    if lower.ends_with("/chat/completions") {
        base.to_string()
    } else if lower.ends_with("/v1")
        || lower.ends_with("/openai")
        || lower.ends_with("/v1beta/openai")
    {
        format!("{base}/chat/completions")
    } else if lower.contains("opencode") {
        format!("{base}/openai/v1/chat/completions")
    } else {
        format!("{base}/v1/chat/completions")
    }
}

pub fn anthropic_messages_url(base: &str) -> String {
    let base = base.trim_end_matches('/');
    if base.is_empty() {
        return format!("{}/v1/messages", LlmProvider::Anthropic.default_base_url());
    }
    let lower = base.to_ascii_lowercase();
    if lower.ends_with("/v1/messages") {
        base.to_string()
    } else if lower.ends_with("/v1") {
        format!("{base}/messages")
    } else {
        format!("{base}/v1/messages")
    }
}

/// Directory that owns runtime data (`models/`, `.env`, `tools/`).
///
/// The current working directory wins when it looks like the app root; then
/// the executable directory and its ancestors are probed. This keeps release
/// builds portable without depending on `CARGO_MANIFEST_DIR`.
pub fn app_dir() -> PathBuf {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    if looks_like_app_dir(&cwd) {
        return cwd;
    }
    if let Ok(exe) = std::env::current_exe() {
        let mut dir = exe.parent().map(Path::to_path_buf);
        let mut depth = 0;
        while let Some(current) = dir {
            if looks_like_app_dir(&current) {
                return current;
            }
            depth += 1;
            if depth > 5 {
                break;
            }
            dir = current.parent().map(Path::to_path_buf);
        }
        if let Some(parent) = exe.parent() {
            return parent.to_path_buf();
        }
    }
    cwd
}

fn looks_like_app_dir(path: &Path) -> bool {
    ["models", ".env", "Cargo.toml", "apps.json"]
        .iter()
        .any(|marker| path.join(marker).exists())
}

/// `<app_dir>/models/<kind>`; created on demand by the downloader.
pub fn model_dir(kind: &str) -> PathBuf {
    app_dir().join("models").join(kind)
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
/// 4. the detected application directory (`app_dir()`).
///
/// No compile-time path is consulted, so a copied release binary never reads
/// configs or data from the build machine's repository.
pub fn resolve_runtime_path(path: impl AsRef<Path>) -> PathBuf {
    let path = path.as_ref();
    if path.is_absolute() {
        return path.to_path_buf();
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    let app_root = app_dir();
    resolve_with_bases(path, &cwd, exe_dir.as_deref(), Some(&app_root))
}

fn candidates_for(
    path: &Path,
    cwd: &Path,
    exe_dir: Option<&Path>,
    app_root: Option<&Path>,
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
    if let Some(app_root) = app_root {
        push_unique(&mut candidates, app_root.join(path));
    }
    candidates
}

fn resolve_with_bases(
    path: &Path,
    cwd: &Path,
    exe_dir: Option<&Path>,
    app_root: Option<&Path>,
) -> PathBuf {
    let candidates = candidates_for(path, cwd, exe_dir, app_root);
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
    if !matches!(
        dir.file_name().and_then(|name| name.to_str()),
        Some("debug" | "release")
    ) {
        return false;
    }
    dir.ancestors()
        .skip(1)
        .take(2)
        .any(|parent| parent.file_name().and_then(|name| name.to_str()) == Some("target"))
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
        .unwrap_or(0.03)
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
        let app_root = Path::new("app");

        let candidates = candidates_for(
            Path::new("apps.json"),
            cwd,
            Some(exe_dir.as_path()),
            Some(app_root),
        );

        assert_eq!(
            candidates,
            vec![
                cwd.join("apps.json"),
                exe_dir.join("apps.json"),
                Path::new("repo").join("apps.json"),
                app_root.join("apps.json"),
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

        let release_dir = Path::new("repo").join("release");
        let candidates = candidates_for(
            Path::new("apps.json"),
            Path::new("work"),
            Some(release_dir.as_path()),
            None,
        );
        assert_eq!(
            candidates,
            vec![
                Path::new("work").join("apps.json"),
                release_dir.join("apps.json"),
            ]
        );
    }

    #[test]
    fn existing_candidate_wins_in_lookup_order() {
        let root = test_dir("lookup");
        let cwd = root.join("work");
        let exe_dir = root.join("repo").join("target").join("release");
        let repo_root = root.join("repo");
        let app_root = root.join("app");
        for dir in [&cwd, &exe_dir, &repo_root, &app_root] {
            fs::create_dir_all(dir).unwrap();
        }

        let relative = Path::new("apps.json");
        let resolve = || {
            resolve_with_bases(
                relative,
                &cwd,
                Some(exe_dir.as_path()),
                Some(app_root.as_path()),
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

        // For target\release builds the repo root wins over the app directory.
        fs::remove_file(cwd.join(relative)).unwrap();
        fs::remove_file(exe_dir.join(relative)).unwrap();
        fs::write(repo_root.join(relative), "{}").unwrap();
        assert_eq!(resolve(), repo_root.join(relative));

        // The detected app directory is the last resort.
        fs::remove_file(repo_root.join(relative)).unwrap();
        fs::write(app_root.join(relative), "{}").unwrap();
        assert_eq!(resolve(), app_root.join(relative));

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
            "JARVIS_LOG_STT=",
            "JARVIS_LOG_TTS=",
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
    fn provider_env_names_use_specific_keys_and_active_generic_fallback() {
        assert_eq!(
            llm_provider_env_names(LlmProvider::Opencode, LlmProvider::Opencode),
            vec!["LLM_API_KEY", "OPENCODE_API_KEY"]
        );
        assert_eq!(
            llm_provider_env_names(LlmProvider::Opencode, LlmProvider::Openai),
            vec!["OPENCODE_API_KEY"]
        );
        assert_eq!(
            llm_provider_env_names(LlmProvider::Openai, LlmProvider::Openai),
            vec!["OPENAI_API_KEY", "LLM_API_KEY"]
        );
        assert_eq!(
            llm_provider_env_names(LlmProvider::Openrouter, LlmProvider::Openai),
            vec!["OPENROUTER_API_KEY"]
        );
        assert_eq!(
            llm_provider_env_names(LlmProvider::Gemini, LlmProvider::Gemini),
            vec!["GEMINI_API_KEY", "GOOGLE_API_KEY", "LLM_API_KEY"]
        );
        assert!(llm_provider_env_names(LlmProvider::Ollama, LlmProvider::Ollama).is_empty());
    }

    #[test]
    fn provider_key_info_prefers_dpapi_store() {
        let dir = test_dir("provider-key-dpapi");
        let db_path = dir.join("jarvis.db");
        crate::secrets::set(
            &db_path,
            crate::secrets::GROQ_API_KEY,
            Some("stored-groq-key"),
        )
        .unwrap();
        let mut cfg = Config::from_env().unwrap();
        cfg.db_path = db_path;
        let (key, source) = cfg.llm_provider_key_info(LlmProvider::Groq);
        assert_eq!(key, "stored-groq-key");
        assert_eq!(source, "app");
        let (ollama_key, ollama_source) = cfg.llm_provider_key_info(LlmProvider::Ollama);
        assert!(ollama_key.is_empty());
        assert_eq!(ollama_source, "local");
        let _ = fs::remove_dir_all(dir);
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
    fn settings_roundtrip_is_atomic_and_reloadable() {
        let dir = test_dir("settings");
        let path = dir.join("settings.json");
        let mut settings = Settings::default();
        settings.llm.provider = LlmProvider::Openrouter;
        settings.llm.base_url = "https://openrouter.ai/api/v1".to_string();
        settings.llm.model = "openrouter/auto".to_string();
        settings.stt.mode = SpeechMode::Api;
        settings.stt.api_provider = "groq".to_string();
        settings.tts.mode = SpeechMode::Api;
        settings.tts.api_provider = "elevenlabs".to_string();
        settings.tts.volume = 42;
        settings.barge_mode = BargeMode::Live;
        settings.island_mode = IslandMode::Active;
        settings.sidebar_collapsed = true;
        settings.save(&path).unwrap();

        assert!(path.exists());
        assert!(!dir.join("settings.json.part").exists());
        let loaded = Settings::load(&path).unwrap().expect("settings");
        assert_eq!(loaded, settings.normalized());
        assert_eq!(loaded.tts.volume, 42);
        assert_eq!(loaded.barge_mode, BargeMode::Live);
        assert_eq!(loaded.island_mode, IslandMode::Active);

        // A corrupt file is reported, not silently treated as valid.
        std::fs::write(&path, "{").unwrap();
        assert!(Settings::load(&path).is_err());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn legacy_settings_keep_schema_marker_for_migration() {
        let dir = test_dir("legacy-settings");
        let path = dir.join("settings.json");
        std::fs::write(
            &path,
            r#"{"llm":{"provider":"openai","base_url":"https://api.openai.com/v1","model":"gpt-4o"}}"#,
        )
        .unwrap();
        let loaded = Settings::load(&path).unwrap().expect("settings");
        assert_eq!(loaded.schema_version, 0);
        assert_eq!(loaded.llm.model, "gpt-4o");

        let mut fresh = Settings::default();
        fresh.tts.speed = 9.0;
        fresh.input.vad_threshold = 0.5;
        fresh.services.shell_mode = "ask".to_string();
        fresh.services.search_mode = "ddg".to_string();
        fresh.personality.preset = "JARVIS".to_string();
        let normalized = fresh.normalized();
        assert_eq!(normalized.schema_version, 1);
        assert_eq!(normalized.tts.speed, 1.5);
        assert_eq!(normalized.input.vad_threshold, 0.05);
        assert_eq!(normalized.services.shell_mode, "confirm");
        assert_eq!(normalized.services.search_mode, "duckduckgo");
        assert_eq!(normalized.personality.preset, "jarvis");

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn settings_save_supports_bare_filename_and_replaces_existing() {
        let name = format!(
            "jarvis-settings-bare-{}-{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or_default()
        );
        let path = PathBuf::from(&name);
        let mut first = Settings::default();
        first.llm.model = "first-model".to_string();
        first.save(&path).unwrap();
        let mut second = first.clone();
        second.llm.model = "second-model".to_string();
        second.save(&path).unwrap();
        let loaded = Settings::load(&path).unwrap().expect("settings");
        assert_eq!(loaded.llm.model, "second-model");
        assert!(!loaded.llm.model.is_empty());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn concurrent_settings_saves_leave_a_valid_complete_file() {
        let dir = test_dir("settings-concurrent");
        let path = dir.join("settings.json");
        let handles: Vec<_> = (0..8)
            .map(|index| {
                let path = path.clone();
                std::thread::spawn(move || {
                    let mut settings = Settings::default();
                    settings.llm.model = format!("model-{index}");
                    settings.tts.volume = index as u8;
                    settings.save(&path).unwrap();
                })
            })
            .collect();
        for handle in handles {
            handle.join().unwrap();
        }
        let loaded = Settings::load(&path).unwrap().expect("settings");
        assert!(loaded.llm.model.starts_with("model-"));
        assert!(loaded.tts.volume <= 7);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn explicit_opencode_provider_wins_over_custom_llm_url() {
        assert_eq!(
            resolve_llm_provider(Some("opencode"), "https://custom.example/v1"),
            LlmProvider::Opencode
        );
        assert_eq!(
            resolve_llm_provider(Some(" openai "), "https://custom.example/v1"),
            LlmProvider::Openai
        );
        assert_eq!(
            resolve_llm_provider(None, "https://custom.example/v1"),
            LlmProvider::Custom
        );
        assert_eq!(
            resolve_llm_provider(Some("   "), "https://custom.example/v1"),
            LlmProvider::Custom
        );
        assert_eq!(
            resolve_llm_provider(Some("nonsense"), "https://api.deepseek.com/v1"),
            LlmProvider::Deepseek
        );
    }

    #[test]
    fn vision_key_preserves_explicit_env_and_clears_for_keyless_provider() {
        assert_eq!(
            resolve_vision_api_key(Some("vision-explicit"), "llm-key"),
            "vision-explicit"
        );
        assert_eq!(resolve_vision_api_key(None, "llm-key"), "llm-key");
        assert_eq!(resolve_vision_api_key(None, ""), "");
        assert_eq!(resolve_vision_api_key(Some("   "), "llm-key"), "llm-key");
    }

    #[test]
    fn from_config_recognizes_all_gigaam_aliases() {
        let mut cfg = Config::from_env().unwrap();
        for alias in ["gigaam", "gigaam_v4", "gigaam-v4", "gigaam4"] {
            cfg.stt_engine = alias.to_string();
            let settings = Settings::from_config(&cfg);
            assert_eq!(settings.stt.local_model, "gigaam", "alias {alias}");
        }
        cfg.stt_engine = "parakeet".to_string();
        assert_eq!(Settings::from_config(&cfg).stt.local_model, "parakeet");
        cfg.stt_engine = "qwen".to_string();
        assert_eq!(Settings::from_config(&cfg).stt.local_model, "qwen");
    }

    #[test]
    fn parakeet_path_only_moves_to_models_when_installed_or_unconfigured() {
        let current = PathBuf::from("custom/parakeet");
        let packaged = PathBuf::from("models/stt/parakeet");
        assert_eq!(
            resolve_parakeet_dir(current.clone(), packaged.clone(), true, true),
            packaged
        );
        assert_eq!(
            resolve_parakeet_dir(current.clone(), packaged.clone(), false, false),
            packaged
        );
        assert_eq!(
            resolve_parakeet_dir(current.clone(), packaged, false, true),
            current
        );
    }

    #[test]
    fn custom_provider_empty_model_clears_previous_model() {
        let mut cfg = Config::from_env().unwrap();
        let mut settings = Settings::from_config(&cfg);
        settings.llm.provider = LlmProvider::Custom;
        settings.llm.base_url = "http://localhost:9999/v1".to_string();
        settings.llm.model = String::new();
        cfg.apply_settings(&settings);
        assert_eq!(cfg.model, "");
    }

    #[test]
    fn settings_overlay_updates_provider_mode_and_device() {
        let mut cfg = Config::from_env().unwrap();
        let mut settings = Settings::from_config(&cfg);
        settings.llm.provider = LlmProvider::Openai;
        settings.llm.base_url = "https://api.openai.com/v1".to_string();
        settings.llm.model = "gpt-test".to_string();
        settings.stt.mode = SpeechMode::Api;
        settings.stt.api_provider = "groq".to_string();
        settings.stt.api_model = "whisper-large-v3".to_string();
        settings.tts.mode = SpeechMode::Api;
        settings.tts.local_engine = "silero".to_string();
        settings.tts.local_voice = "aidar".to_string();
        settings.tts.volume = 25;
        settings.preferred_output_device = Some("device-1".to_string());
        settings.island_mode = IslandMode::Hidden;
        cfg.apply_settings(&settings);

        assert_eq!(cfg.llm_provider, LlmProvider::Openai);
        assert_eq!(cfg.model, "gpt-test");
        assert_eq!(cfg.stt_mode, SpeechMode::Api);
        assert_eq!(cfg.stt_api_provider, "groq");
        assert_eq!(cfg.stt_api_model, "whisper-large-v3");
        assert_eq!(cfg.tts_mode, SpeechMode::Api);
        assert_eq!(cfg.tts_engine, "silero");
        assert_eq!(cfg.silero_speaker, "aidar");
        assert!((cfg.tts_volume - 0.25).abs() < f32::EPSILON);
        assert_eq!(cfg.preferred_output_device.as_deref(), Some("device-1"));
        assert_eq!(cfg.island_mode, IslandMode::Hidden);
    }

    #[test]
    fn system_log_switches_default_off_and_roundtrip() {
        let defaults = Settings::default();
        assert!(!defaults.system.log_stt);
        assert!(!defaults.system.log_tts);

        let mut settings = defaults;
        settings.system.log_stt = true;
        settings.system.log_tts = true;
        let encoded = serde_json::to_string(&settings).unwrap();
        let decoded: Settings = serde_json::from_str(&encoded).unwrap();
        let normalized = decoded.normalized();
        assert!(normalized.system.log_stt);
        assert!(normalized.system.log_tts);
    }

    #[test]
    fn provider_urls_cover_native_and_compatible_endpoints() {
        assert_eq!(
            llm_chat_url(LlmProvider::Openai, "https://api.openai.com/v1"),
            "https://api.openai.com/v1/chat/completions"
        );
        assert_eq!(
            llm_chat_url(
                LlmProvider::Gemini,
                "https://generativelanguage.googleapis.com/v1beta/openai"
            ),
            "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions"
        );
        assert_eq!(
            llm_chat_url(LlmProvider::Opencode, "https://opencode.ai/inference/go"),
            "https://opencode.ai/inference/go/openai/v1/chat/completions"
        );
        assert_eq!(
            llm_chat_url(LlmProvider::Anthropic, "https://api.anthropic.com"),
            "https://api.anthropic.com/v1/messages"
        );
        assert_eq!(
            anthropic_messages_url("https://api.anthropic.com/v1"),
            "https://api.anthropic.com/v1/messages"
        );
        assert_eq!(
            anthropic_messages_url("https://proxy.example/v1/messages"),
            "https://proxy.example/v1/messages"
        );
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
        assert_eq!(barge_in_min_rms_from(None), 0.03);
        assert_eq!(barge_in_min_rms_from(Some("0.02")), 0.02);
        assert_eq!(barge_in_min_rms_from(Some("bad")), 0.03);
        assert_eq!(barge_in_min_rms_from(Some("0.0001")), 0.001);
        assert_eq!(barge_in_min_rms_from(Some("5")), 0.1);
        assert_eq!(barge_in_min_rms_from(Some("NaN")), 0.03);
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

    #[test]
    fn language_setting_normalizes_and_defaults_to_american_english() {
        assert_eq!(normalize_language("en-US"), "en-US");
        assert_eq!(normalize_language("english"), "en-US");
        assert_eq!(normalize_language("ru-RU"), "ru-RU");
        assert_eq!(normalize_language("ru"), "ru-RU");
        assert_eq!(normalize_language("RU_ru"), "ru-RU");
        assert_eq!(normalize_language("de-DE"), "en-US");

        let settings = Settings::default();
        assert_eq!(settings.language, "en-US");
        let normalized = Settings {
            language: "ru".to_string(),
            ..Default::default()
        }
        .normalized();
        assert_eq!(normalized.language, "ru-RU");
    }
}
