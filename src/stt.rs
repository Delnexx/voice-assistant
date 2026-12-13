use std::path::Path;
use std::process::Command;
#[cfg(feature = "qwen-fallback")]
use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use regex::Regex;
#[cfg(feature = "qwen-fallback")]
use sherpa_onnx::{
    OfflineQwen3ASRModelConfig, OfflineRecognizer, OfflineRecognizerConfig,
    OfflineTransducerModelConfig, Wave,
};

use crate::aliases;
use crate::config::{self, Config, SpeechMode};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const STT_HTTP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

fn http_client() -> &'static reqwest::blocking::Client {
    static CLIENT: OnceLock<reqwest::blocking::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::blocking::Client::builder()
            .timeout(STT_HTTP_TIMEOUT)
            .build()
            .unwrap_or_else(|_| reqwest::blocking::Client::new())
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SttOutcome {
    pub text: String,
    pub engine: &'static str,
    pub stt_ms: u64,
    pub aliases_ms: u64,
}

fn is_gigaam(cfg: &Config) -> bool {
    matches!(
        cfg.stt_engine.as_str(),
        "gigaam" | "gigaam_v4" | "gigaam-v4" | "gigaam4"
    )
}

fn is_parakeet(cfg: &Config) -> bool {
    cfg.stt_engine == "parakeet"
}

/// Transcribe a WAV file. GigaAM-v4 (ru/en) and Parakeet-TDT are local
/// engines; Qwen3-ASR is an optional fallback. API mode uploads the WAV
/// directly with no word-replacement post-processing.
pub fn transcribe(cfg: &Config, wav: &Path) -> Result<String> {
    transcribe_timed(cfg, wav).map(|outcome| outcome.text)
}

/// Transcribe a WAV file and return engine/timing metrics alongside the text.
pub fn transcribe_timed(cfg: &Config, wav: &Path) -> Result<SttOutcome> {
    let engine_started = Instant::now();
    let (raw, engine) = if cfg.stt_mode == SpeechMode::Api {
        (transcribe_api(cfg, wav)?, "api")
    } else if is_gigaam(cfg) {
        match transcribe_gigaam_raw(cfg, wav) {
            Ok(raw) => (raw, "gigaam"),
            Err(err) if cfg.stt_fallback_qwen => {
                eprintln!("stt: GigaAM: {err}; fallback Qwen3-ASR");
                (transcribe_qwen_raw(cfg, wav)?, "qwen")
            }
            Err(err) => return Err(err),
        }
    } else if is_parakeet(cfg) {
        (transcribe_parakeet_raw(cfg, wav)?, "parakeet")
    } else {
        (transcribe_qwen_raw(cfg, wav)?, "qwen")
    };
    let stt_ms = engine_started.elapsed().as_millis() as u64;

    let aliases_started = Instant::now();
    let text = if cfg.stt_mode == SpeechMode::Api || is_parakeet(cfg) {
        // Provider transcripts and Parakeet are multilingual and already
        // punctuated. Do not apply the local GigaAM alias dictionary to them.
        filter_hallucinations(&raw)
    } else {
        fix_asr(&filter_hallucinations(&raw))
    };
    let aliases_ms = aliases_started.elapsed().as_millis() as u64;

    if cfg.debug {
        eprintln!(
            "[{}] [stt] engine={engine} stt_ms={stt_ms}ms aliases_ms={aliases_ms}ms text={text:?}",
            config::log_timestamp()
        );
    }

    Ok(SttOutcome {
        text,
        engine,
        stt_ms,
        aliases_ms,
    })
}

/// GigaAM needs no model load in this process: the GGUF is memory-mapped by
/// audiocpp_cli on every call. Just verify the files and report readiness.
pub fn warmup(cfg: &Config) {
    if cfg.stt_mode == SpeechMode::Api {
        eprintln!(
            "stt: API {} ({})",
            cfg.stt_api_model,
            if cfg.stt_api_provider == "custom" {
                cfg.stt_api_base_url.as_str()
            } else {
                cfg.stt_api_provider.as_str()
            }
        );
        return;
    }
    if is_parakeet(cfg) {
        if crate::models::parakeet_ready(&cfg.parakeet_dir) {
            eprintln!("stt: Parakeet-TDT 0.6B v3 ready");
        } else {
            eprintln!(
                "stt: Parakeet-TDT не скачан ({}) — откройте Настройки → Модели",
                cfg.parakeet_dir.display()
            );
        }
        return;
    }
    if is_gigaam(cfg) {
        let bin_ok = cfg.gigaam_bin.exists();
        let model_ok = cfg.gigaam_model.exists();
        if bin_ok && model_ok {
            eprintln!("stt: GigaAM-v4 ru/en ready");
            return;
        }
        eprintln!(
            "stt: GigaAM не найден (bin={}, model={})",
            cfg.gigaam_bin.display(),
            cfg.gigaam_model.display()
        );
        if cfg.stt_fallback_qwen {
            eprintln!("stt: загружаю Qwen3-ASR как fallback");
        } else {
            return;
        }
    }

    #[cfg(not(feature = "qwen-fallback"))]
    {
        eprintln!(
            "stt: Qwen3-ASR fallback отключён при сборке (feature `qwen-fallback` выключена)"
        );
    }

    #[cfg(feature = "qwen-fallback")]
    match qwen_engine(cfg) {
        Ok(_) => eprintln!("stt: Qwen3-ASR 1.7B INT8 ready"),
        Err(err) => eprintln!("stt: Qwen3-ASR недоступен: {err}"),
    }
}

fn transcribe_gigaam_raw(cfg: &Config, wav: &Path) -> Result<String> {
    if !cfg.gigaam_bin.exists() {
        bail!("audiocpp_cli не найден: {}", cfg.gigaam_bin.display());
    }
    if !cfg.gigaam_model.exists() {
        bail!("GigaAM GGUF не найден: {}", cfg.gigaam_model.display());
    }

    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let sequence = COUNTER.fetch_add(1, Ordering::Relaxed);
    let text_path = cfg
        .temp_dir
        .join(format!("stt_gigaam_{}_{sequence}.txt", std::process::id()));

    let mut command = Command::new(&cfg.gigaam_bin);
    command
        .arg("--task")
        .arg("asr")
        .arg("--family")
        .arg("gigaam_asr")
        .arg("--model")
        .arg(&cfg.gigaam_model)
        .arg("--audio")
        .arg(wav)
        .arg("--backend")
        .arg("cpu")
        .arg("--threads")
        .arg(cfg.gigaam_threads.max(1).to_string())
        .arg("--text-out")
        .arg(&text_path);
    if !cfg.gigaam_language.is_empty() && cfg.gigaam_language != "auto" {
        command.arg("--language").arg(&cfg.gigaam_language);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }

    let output = command
        .output()
        .with_context(|| format!("не удалось запустить {}", cfg.gigaam_bin.display()))?;
    let raw = std::fs::read_to_string(&text_path).unwrap_or_default();
    let _ = std::fs::remove_file(&text_path);

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!(
            "audiocpp_cli exited with {}: {}",
            output.status,
            stderr.trim()
        );
    }

    let cleaned = raw
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    Ok(cleaned)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TranscriptionRequest {
    url: String,
    model: String,
    language: Option<String>,
}

fn transcription_request(cfg: &Config) -> TranscriptionRequest {
    let base = cfg.stt_api_base_url.trim_end_matches('/');
    let url = if base.ends_with("/audio/transcriptions") {
        base.to_string()
    } else if base.ends_with("/v1") || base.ends_with("/openai") {
        format!("{base}/audio/transcriptions")
    } else {
        format!("{base}/v1/audio/transcriptions")
    };
    let language = match cfg.stt_api_language.trim().to_lowercase().as_str() {
        "" | "auto" => None,
        "russian" | "ru" => Some("ru".to_string()),
        "english" | "en" => Some("en".to_string()),
        other => Some(other.to_string()),
    };
    TranscriptionRequest {
        url,
        model: cfg.stt_api_model.trim().to_string(),
        language,
    }
}

fn transcribe_api(cfg: &Config, wav: &Path) -> Result<String> {
    let request = transcription_request(cfg);
    let client = http_client();
    let mut form = reqwest::blocking::multipart::Form::new()
        .text("model", request.model)
        .text("response_format", "json")
        .file("file", wav)
        .with_context(|| format!("open {} for STT upload", wav.display()))?;
    if let Some(language) = request.language {
        form = form.text("language", language);
    }
    let mut builder = client.post(&request.url);
    if !cfg.stt_api_key.trim().is_empty() {
        builder = builder.bearer_auth(cfg.stt_api_key.trim());
    }
    let response = builder
        .multipart(form)
        .send()
        .with_context(|| format!("STT API {}", request.url))?;
    let status = response.status();
    let text = response.text().unwrap_or_default();
    if !status.is_success() {
        bail!(
            "STT API HTTP {status}: {}",
            text.chars().take(300).collect::<String>()
        );
    }
    let value: serde_json::Value =
        serde_json::from_str(&text).context("STT API returned invalid JSON")?;
    Ok(value["text"]
        .as_str()
        .unwrap_or_default()
        .trim()
        .to_string())
}

#[cfg(feature = "qwen-fallback")]
struct ParakeetEngine {
    recognizer: OfflineRecognizer,
}

#[cfg(feature = "qwen-fallback")]
static PARAKEET_ENGINE: OnceLock<Mutex<Option<ParakeetEngine>>> = OnceLock::new();

#[cfg(feature = "qwen-fallback")]
fn parakeet_engine(cfg: &Config) -> Result<std::sync::MutexGuard<'static, Option<ParakeetEngine>>> {
    let slot = PARAKEET_ENGINE.get_or_init(|| Mutex::new(None));
    let mut guard = slot
        .lock()
        .map_err(|_| anyhow::anyhow!("Parakeet lock poisoned"))?;
    if guard.is_none() {
        // A failed load (for example before the model is downloaded) must not
        // be cached: leave the slot empty so the next call retries.
        *guard = Some(ParakeetEngine::new(cfg)?);
    }
    Ok(guard)
}

#[cfg(feature = "qwen-fallback")]
impl ParakeetEngine {
    fn new(cfg: &Config) -> Result<Self> {
        let dir = &cfg.parakeet_dir;
        let encoder = dir.join("encoder.int8.onnx");
        let decoder = dir.join("decoder.int8.onnx");
        let joiner = dir.join("joiner.int8.onnx");
        let tokens = dir.join("tokens.txt");
        for path in [&encoder, &decoder, &joiner, &tokens] {
            if !path.exists() {
                bail!(
                    "не найден {} (скачай Parakeet-TDT 0.6B v3 в настройках)",
                    path.display()
                );
            }
        }
        let mut config = OfflineRecognizerConfig::default();
        config.feat_config.sample_rate = 16000;
        config.feat_config.feature_dim = 128;
        config.model_config.transducer = OfflineTransducerModelConfig {
            encoder: Some(encoder.to_string_lossy().to_string()),
            decoder: Some(decoder.to_string_lossy().to_string()),
            joiner: Some(joiner.to_string_lossy().to_string()),
        };
        config.model_config.tokens = Some(tokens.to_string_lossy().to_string());
        config.model_config.num_threads = cfg.parakeet_threads.max(1);
        config.model_config.provider = Some("cpu".to_string());
        config.model_config.model_type = Some("nemo_transducer".to_string());
        config.decoding_method = Some("greedy_search".to_string());
        let recognizer =
            OfflineRecognizer::create(&config).context("не удалось создать Parakeet-TDT")?;
        Ok(ParakeetEngine { recognizer })
    }
}

#[cfg(feature = "qwen-fallback")]
fn transcribe_parakeet_raw(cfg: &Config, wav: &Path) -> Result<String> {
    let wave_path = wav.to_string_lossy();
    let wave = Wave::read(wave_path.as_ref()).with_context(|| format!("WAV {}", wav.display()))?;
    let engine = parakeet_engine(cfg)?;
    let engine = engine.as_ref().context("Parakeet-TDT не загрузился")?;
    let stream = engine.recognizer.create_stream();
    stream.accept_waveform(wave.sample_rate(), wave.samples());
    engine.recognizer.decode(&stream);
    let result = stream
        .get_result()
        .context("Parakeet-TDT не вернул результат")?;
    Ok(result.text.trim().to_string())
}

#[cfg(not(feature = "qwen-fallback"))]
fn transcribe_parakeet_raw(_cfg: &Config, _wav: &Path) -> Result<String> {
    bail!(
        "Parakeet-TDT отключён при сборке. Пересобери с feature `qwen-fallback` \
         (по умолчанию включена) или выбери GigaAM."
    )
}

#[cfg(feature = "qwen-fallback")]
struct QwenEngine {
    recognizer: OfflineRecognizer,
}

#[cfg(feature = "qwen-fallback")]
static QWEN_ENGINE: OnceLock<std::result::Result<Mutex<QwenEngine>, String>> = OnceLock::new();

#[cfg(feature = "qwen-fallback")]
fn qwen_engine(cfg: &Config) -> Result<&'static Mutex<QwenEngine>> {
    match QWEN_ENGINE.get_or_init(|| {
        QwenEngine::new(cfg)
            .map(Mutex::new)
            .map_err(|err| format!("{err:#}"))
    }) {
        Ok(engine) => Ok(engine),
        Err(err) => bail!("{err}"),
    }
}

#[cfg(feature = "qwen-fallback")]
impl QwenEngine {
    fn new(cfg: &Config) -> Result<Self> {
        let dir = &cfg.qwen_asr_dir;
        let conv_frontend = dir.join("conv_frontend.onnx");
        let encoder = dir.join("encoder.int8.onnx");
        let decoder = dir.join("decoder.int8.onnx");
        let tokenizer = dir.join("tokenizer");
        for path in [&conv_frontend, &encoder, &decoder, &tokenizer] {
            if !path.exists() {
                bail!("не найден {} (скачай Qwen3-ASR 1.7B INT8)", path.display());
            }
        }

        let mut config = OfflineRecognizerConfig::default();
        config.model_config.qwen3_asr = OfflineQwen3ASRModelConfig {
            conv_frontend: Some(conv_frontend.to_string_lossy().to_string()),
            encoder: Some(encoder.to_string_lossy().to_string()),
            decoder: Some(decoder.to_string_lossy().to_string()),
            tokenizer: Some(tokenizer.to_string_lossy().to_string()),
            max_total_len: 512,
            max_new_tokens: cfg.qwen_asr_max_new_tokens,
            temperature: 1e-6,
            top_p: 0.8,
            seed: 42,
            // No hotwords: on noise and long clips Qwen copied the bare
            // hotword list into the transcript. Names are corrected afterwards
            // by fix_asr and the optional aliases.json instead.
            hotwords: None,
        };
        config.model_config.tokens = Some(String::new());
        config.model_config.provider = Some(cfg.qwen_asr_provider.clone());
        config.model_config.num_threads = cfg.qwen_asr_threads;
        config.model_config.debug = cfg.qwen_asr_debug;

        let recognizer =
            OfflineRecognizer::create(&config).context("не удалось создать Qwen3-ASR")?;
        Ok(QwenEngine { recognizer })
    }
}

#[cfg(feature = "qwen-fallback")]
fn transcribe_qwen_raw(cfg: &Config, wav: &Path) -> Result<String> {
    let wave_path = wav.to_string_lossy();
    let wave = Wave::read(wave_path.as_ref()).with_context(|| format!("WAV {}", wav.display()))?;
    let engine = qwen_engine(cfg)?;
    let engine = engine
        .lock()
        .map_err(|_| anyhow::anyhow!("Qwen3-ASR lock poisoned"))?;
    let stream = engine.recognizer.create_stream();
    if let Some(language) = &cfg.qwen_asr_language {
        stream.set_option("language", language);
    }
    stream.accept_waveform(wave.sample_rate(), wave.samples());
    engine.recognizer.decode(&stream);
    let result = stream
        .get_result()
        .context("Qwen3-ASR не вернул результат")?;
    Ok(clean_qwen_text(&result.text))
}

/// Without the `qwen-fallback` feature the binary has no sherpa-onnx at all.
/// Keep the call site intact and return an actionable error instead.
#[cfg(not(feature = "qwen-fallback"))]
fn transcribe_qwen_raw(_cfg: &Config, _wav: &Path) -> Result<String> {
    bail!(
        "Qwen3-ASR fallback отключён при сборке. Пересобери с feature `qwen-fallback` \
         (по умолчанию включена) или используй GigaAM."
    )
}

#[cfg(feature = "qwen-fallback")]
fn clean_qwen_text(text: &str) -> String {
    // The model can return "language Russian<asr_text>actual text".
    let text = text
        .rsplit_once("<asr_text>")
        .map(|(_, tail)| tail)
        .unwrap_or(text)
        .trim();
    text.trim_matches(|ch: char| ch == '"' || ch == '\'' || ch.is_whitespace())
        .to_string()
}

/// Frequent universal mishearings of tech terms on mixed Russian/English
/// speech. Personal names and local playlists live in the optional
/// `aliases.json` (see `aliases.example.json`), never in the binary.
fn fix_asr(text: &str) -> String {
    apply_alias_rules(&apply_builtin_fixes(text), alias_fixes())
}

fn apply_builtin_fixes(text: &str) -> String {
    let mut out = text.to_string();
    for (re, replacement) in builtin_fixes() {
        out = re.replace_all(&out, *replacement).to_string();
    }
    out
}

fn builtin_fixes() -> &'static [(Regex, &'static str)] {
    static FIXES: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();
    FIXES.get_or_init(|| {
        vec![
            (
                Regex::new(r"(?i)\bдокер\s+компас\b").unwrap(),
                "Docker Compose",
            ),
            (Regex::new(r"(?i)\bкурул\b").unwrap(), "curl"),
            (Regex::new(r"(?i)\bкомпас\b").unwrap(), "Compose"),
            (Regex::new(r"(?i)\bхлещи\b").unwrap(), "включи"),
            (
                Regex::new(r"(?i)\bатек\b|\bатэк\b|\bатэка\b|\bртэкс\b").unwrap(),
                "RTX",
            ),
            (Regex::new(r"(?i)\bбитк[её]рт\b").unwrap(), "биткоин"),
            (Regex::new(r"(?i)\bgta\s+ve\b").unwrap(), "GTA VI"),
            // "Сборки-порты" is a general phrase for unofficial PC ports; do
            // not normalize it into "сборки ПК" (hardware builds).
            (
                Regex::new(r"(?i)\bсборк[а-я]*[\s-]+порт[а-я]*\b").unwrap(),
                "сборки-порты",
            ),
            (
                Regex::new(
                    r"(?i)\bгта\s*6\b|\bгата\s*6\b|\bgta\s*6\b|\bgta\s+шесть\b|\bджетей\s+шесть\b|\bджет[-\s]?эй\s+шесть\b|\bджетэй\s+шесть\b",
                )
                .unwrap(),
                "GTA 6",
            ),
            (Regex::new(r"(?i)\bгода\s+6\b").unwrap(), "GTA VI"),
        ]
    })
}

struct AliasFix {
    regex: Regex,
    replacement: String,
    requires_any: Vec<String>,
}

fn alias_fixes() -> &'static [AliasFix] {
    static FIXES: OnceLock<Vec<AliasFix>> = OnceLock::new();
    FIXES.get_or_init(|| {
        aliases::load()
            .asr_replacements
            .iter()
            .filter_map(|rule| match Regex::new(&rule.pattern) {
                Ok(regex) => Some(AliasFix {
                    regex,
                    replacement: rule.replacement.clone(),
                    requires_any: rule.requires_any.clone(),
                }),
                Err(err) => {
                    eprintln!("aliases.json: invalid regex {:?}: {err}", rule.pattern);
                    None
                }
            })
            .collect()
    })
}

fn apply_alias_rules(text: &str, rules: &[AliasFix]) -> String {
    let mut out = text.to_string();
    let apply = |out: &mut String, rule: &AliasFix| {
        *out = rule
            .regex
            .replace_all(out, rule.replacement.as_str())
            .to_string();
    };

    // Unconditional rules first so normalized context words (CNF, Larp, ...)
    // are visible to rules that use `requires_any`.
    for rule in rules.iter().filter(|rule| rule.requires_any.is_empty()) {
        apply(&mut out, rule);
    }
    for rule in rules.iter().filter(|rule| !rule.requires_any.is_empty()) {
        let lower = out.to_lowercase();
        let matches_context = rule
            .requires_any
            .iter()
            .any(|needle| lower.contains(&needle.to_lowercase()));
        if matches_context {
            apply(&mut out, rule);
        }
    }
    out
}

/// ASR models produce stock phrases on silence and music. Drop clips that
/// decode to a known artifact or to the same word/phrase repeated over and
/// over ("Good luck. Good luck. Good luck.").
pub(crate) fn filter_hallucinations(text: &str) -> String {
    let norm = normalize(text);
    if norm.is_empty() {
        return String::new();
    }

    const BLACKLIST: &[&str] = &[
        "продолжение следует",
        "субтитры сделал",
        "субтитры создавал",
        "редактор субтитров",
        "подписывайтесь на канал",
        "спасибо за просмотр",
        "спасибо за внимание",
        "ставьте лайки",
        "спокойная музыка",
        "до свидания",
        "досвидания",
        "you",
        "thank you",
        "thanks for watching",
        "good luck",
        "bye",
        "mbc news",
    ];

    if BLACKLIST.contains(&norm.as_str()) {
        return String::new();
    }

    for prefix in [
        "субтитры ",
        "субтитры",
        "корректор",
        "продолжение следует",
        "редактор субтитров",
    ] {
        if norm.starts_with(prefix) {
            return String::new();
        }
    }

    if is_repetitive(&norm) {
        return String::new();
    }

    text.trim().to_string()
}

fn normalize(text: &str) -> String {
    let lowered = text.to_lowercase();
    let cleaned: String = lowered
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c.is_whitespace() {
                c
            } else {
                ' '
            }
        })
        .collect();
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn is_repetitive(norm: &str) -> bool {
    let words: Vec<&str> = norm.split_whitespace().collect();
    if words.len() < 3 {
        return false;
    }

    // Same word repeated: "good good good" / "you you you you".
    let mut counts = std::collections::HashMap::new();
    for word in &words {
        *counts.entry(*word).or_insert(0usize) += 1;
    }
    let most = counts.values().copied().max().unwrap_or(0);

    const ARTIFACT_WORDS: &[&str] = &[
        "good", "luck", "you", "thank", "thanks", "bye", "okay", "ok", "wow",
    ];
    if counts.len() == 1 && (most >= 4 || ARTIFACT_WORDS.contains(&words[0])) {
        return true;
    }
    if counts.len() <= 2 && most >= 3 && words.len() >= 4 {
        return true;
    }

    // Same short phrase repeated: "you got it you got it".
    for n in 2..=3 {
        if words.len() < n * 2 {
            continue;
        }
        let mut grams = std::collections::HashMap::new();
        for window in words.windows(n) {
            *grams.entry(window.join(" ")).or_insert(0usize) += 1;
        }
        let repeated = grams.values().copied().max().unwrap_or(0);
        if repeated >= 2 && repeated * n * 4 >= words.len() * 3 {
            return true;
        }
    }

    false
}

#[cfg(test)]
mod tests {
    use super::{
        AliasFix, apply_alias_rules, apply_builtin_fixes, filter_hallucinations,
        transcription_request,
    };
    use crate::config::Config;

    use regex::Regex;

    #[cfg(feature = "qwen-fallback")]
    #[test]
    fn parakeet_failed_load_is_not_cached_and_retries() {
        let first = std::env::temp_dir().join(format!(
            "jarvis-parakeet-missing-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or_default()
        ));
        let second = first.with_file_name("jarvis-parakeet-retry");
        let mut cfg = Config::from_env().unwrap();
        cfg.parakeet_dir = first.clone();
        let first_error = match super::parakeet_engine(&cfg) {
            Ok(_) => panic!("missing model directory must fail"),
            Err(error) => format!("{error:#}"),
        };
        assert!(first_error.contains(&first.display().to_string()));
        assert!(
            super::PARAKEET_ENGINE
                .get()
                .expect("initialized")
                .lock()
                .expect("lock")
                .is_none(),
            "failed load must leave the slot empty"
        );

        cfg.parakeet_dir = second.clone();
        let second_error = match super::parakeet_engine(&cfg) {
            Ok(_) => panic!("missing model directory must still fail"),
            Err(error) => format!("{error:#}"),
        };
        assert!(
            second_error.contains(&second.display().to_string()),
            "the second call must retry with the new path: {second_error}"
        );
    }

    #[test]
    fn api_transcription_request_uses_openai_compatible_paths() {
        let mut cfg = Config::from_env().unwrap();
        cfg.stt_api_base_url = "https://api.openai.com/v1".to_string();
        cfg.stt_api_model = "gpt-4o-mini-transcribe".to_string();
        cfg.stt_api_language = "ru".to_string();
        let request = transcription_request(&cfg);
        assert_eq!(
            request.url,
            "https://api.openai.com/v1/audio/transcriptions"
        );
        assert_eq!(request.model, "gpt-4o-mini-transcribe");
        assert_eq!(request.language.as_deref(), Some("ru"));

        cfg.stt_api_base_url = "https://api.groq.com/openai/v1".to_string();
        cfg.stt_api_language = "auto".to_string();
        let request = transcription_request(&cfg);
        assert_eq!(
            request.url,
            "https://api.groq.com/openai/v1/audio/transcriptions"
        );
        assert_eq!(request.language, None);

        cfg.stt_api_base_url = "https://stt.example/audio/transcriptions".to_string();
        let request = transcription_request(&cfg);
        assert_eq!(request.url, "https://stt.example/audio/transcriptions");
    }

    #[test]
    fn drops_known_asr_artifacts() {
        assert_eq!(filter_hallucinations("Продолжение следует..."), "");
        assert_eq!(filter_hallucinations("Субтитры сделал DimaTorzok"), "");
        assert_eq!(
            filter_hallucinations("Good luck. Good luck. Good luck."),
            ""
        );
        assert_eq!(filter_hallucinations("Good. Good. Good."), "");
        assert_eq!(filter_hallucinations("You got it, you got it."), "");
        assert_eq!(filter_hallucinations("you"), "");
    }

    #[test]
    fn keeps_real_speech() {
        let ru = "Проверка микрофона. Раз, два, три. Это Джарвис.";
        assert_eq!(filter_hallucinations(ru), ru);

        let en = "Hello. This is a quick test of English speech recognition.";
        assert_eq!(filter_hallucinations(en), en);

        let mixed = "Задеплой через Docker в Kubernetes, проверь git status.";
        assert_eq!(filter_hallucinations(mixed), mixed);
    }

    #[test]
    fn fixes_universal_tech_mishearings() {
        assert_eq!(
            apply_builtin_fixes("курул и докер компас"),
            "curl и Docker Compose"
        );
        assert_eq!(apply_builtin_fixes("биткёрт"), "биткоин");
        assert_eq!(
            apply_builtin_fixes("на АТЭК пять тысяч девяносто"),
            "на RTX пять тысяч девяносто"
        );
        assert_eq!(apply_builtin_fixes("винда и RTX 5090"), "винда и RTX 5090");
        assert_eq!(
            apply_builtin_fixes("какие сборки порты для гта 6"),
            "какие сборки-порты для GTA 6"
        );
    }

    #[test]
    fn personal_names_are_not_built_in() {
        assert_eq!(
            apply_builtin_fixes("Бэдгерд и Роллс Ройс"),
            "Бэдгерд и Роллс Ройс"
        );
        assert_eq!(apply_builtin_fixes("гонсулат"), "гонсулат");
    }

    #[test]
    fn alias_rules_honor_requires_any() {
        let rules = vec![
            AliasFix {
                regex: Regex::new(r"(?i)\bтестовый\b").unwrap(),
                replacement: "Test Artist".to_string(),
                requires_any: Vec::new(),
            },
            AliasFix {
                regex: Regex::new(r"(?i)\bвинда\b").unwrap(),
                replacement: "PortName".to_string(),
                requires_any: vec!["Port".to_string()],
            },
        ];

        assert_eq!(
            apply_alias_rules("включи тестовый", &rules),
            "включи Test Artist"
        );
        assert_eq!(apply_alias_rules("просто винда", &rules), "просто винда");
        assert_eq!(apply_alias_rules("Port винда", &rules), "Port PortName");
    }
}
