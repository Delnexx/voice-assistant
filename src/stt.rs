use std::path::Path;
use std::process::Command;
#[cfg(feature = "qwen-fallback")]
use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result, bail};
use regex::Regex;
#[cfg(feature = "qwen-fallback")]
use sherpa_onnx::{OfflineQwen3ASRModelConfig, OfflineRecognizer, OfflineRecognizerConfig, Wave};

use crate::config::Config;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn is_gigaam(cfg: &Config) -> bool {
    matches!(
        cfg.stt_engine.as_str(),
        "gigaam" | "gigaam_v4" | "gigaam-v4" | "gigaam4"
    )
}

/// Transcribe a WAV file. GigaAM-v4 (ru/en) is the primary engine; Qwen3-ASR
/// is an optional fallback if the GigaAM binary/model is unavailable or fails.
pub fn transcribe(cfg: &Config, wav: &Path) -> Result<String> {
    if is_gigaam(cfg) {
        match transcribe_gigaam(cfg, wav) {
            Ok(text) => return Ok(text),
            Err(err) if cfg.stt_fallback_qwen => {
                eprintln!("stt: GigaAM: {err}; fallback Qwen3-ASR");
                return transcribe_qwen(cfg, wav);
            }
            Err(err) => return Err(err),
        }
    }
    transcribe_qwen(cfg, wav)
}

/// GigaAM needs no model load in this process: the GGUF is memory-mapped by
/// audiocpp_cli on every call. Just verify the files and report readiness.
pub fn warmup(cfg: &Config) {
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

fn transcribe_gigaam(cfg: &Config, wav: &Path) -> Result<String> {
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
    Ok(fix_asr(&filter_hallucinations(&cleaned)))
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
            // No hotwords: on noise and long clips Qwen copied the bare list
            // into the transcript ("Rolls-Royce, CNF, Larp..."). Names are
            // corrected afterwards by fix_asr instead.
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
fn transcribe_qwen(cfg: &Config, wav: &Path) -> Result<String> {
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
    let text = filter_hallucinations(&clean_qwen_text(&result.text));
    Ok(fix_asr(&text))
}

/// Without the `qwen-fallback` feature the binary has no sherpa-onnx at all.
/// Keep the call site intact and return an actionable error instead.
#[cfg(not(feature = "qwen-fallback"))]
fn transcribe_qwen(_cfg: &Config, _wav: &Path) -> Result<String> {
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

/// Frequent mishearings of nicknames and tech terms that ASR makes on mixed
/// Russian/English speech. Fix them before the LLM sees the text.
fn fix_asr(text: &str) -> String {
    static FIXES: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();
    let fixes = FIXES.get_or_init(|| {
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
            (Regex::new(r"(?i)\bгонсулат\b").unwrap(), "GONE.Fludd"),
            (
                Regex::new(r"(?i)\bгонфлат\b|\bгонфлад\b").unwrap(),
                "GONE.Fludd",
            ),
            (Regex::new(r"(?i)\bmatkit\b").unwrap(), "madk1d"),
            (Regex::new(r"(?i)\b21\s+switch\b").unwrap(), "21 Savage"),
            (Regex::new(r"(?i)\bgta\s+ve\b").unwrap(), "GTA VI"),
            (Regex::new(r"(?i)\bбет\s+к[её]рт\b").unwrap(), "Badcurt"),
            (
                Regex::new(r"(?i)\bбэдгерд\b|\bбэджерд\b|\bбаджерд\b|\bбаджер\b").unwrap(),
                "badCurt",
            ),
            (
                Regex::new(
                    r"(?i)\bbadgerd?\b|\bbad\s+curd\b|\bbad\s+code\b|\bбад\s*к[её]р[тд]\b|\bбедгерт\b|\bбэдгерт\b|\bбеткирд\b|\bбэдкирт\b|\bбэд\s*код\b|\bбэдкод\b",
                )
                .unwrap(),
                "badCurt",
            ),
            (
                Regex::new(r"(?i)\bбэдк[её]рт\b|\bбэдкурт\b").unwrap(),
                "badCurt",
            ),
            (
                Regex::new(r"(?i)\bроллс?[\s-]*ройк[а-я]*\b|\bролл\s+сроики\b").unwrap(),
                "Rolls-Royce",
            ),
            (
                Regex::new(r"(?i)\bроллс[\s-]*ройс\b|\brolls[\s-]*royce?\b").unwrap(),
                "Rolls-Royce",
            ),
            (Regex::new(r"(?i)\bкарвиз\b|\bкарвис\b").unwrap(), "Carviz"),
            // "Сборки-порты" — это фанатские ПК-порты GTA 6 (CNF/Larp,
            // Leonida, Americas), а не железо. Не превращаем их в «сборки ПК».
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
            // Unofficial GTA 6 PC port builds; Qwen often returns them in
            // Cyrillic even when the hotword hint is present.
            (
                Regex::new(r"(?i)\bснф\b|\bкнф\b|\bцнф\b|\bсенев\b").unwrap(),
                "CNF",
            ),
            (Regex::new(r"(?i)\bларп\b|\bлаб\b").unwrap(), "Larp"),
            (
                Regex::new(r"(?i)\bлеонид[аы]\b|\bленда\b").unwrap(),
                "Leonida",
            ),
            (
                Regex::new(
                    r"(?i)\bмаикс\b|\bмайкс\b|\bамерикас\b|\bамериказ\b|\bамейкос\b",
                )
                .unwrap(),
                "Americas",
            ),
            (
                Regex::new(r"(?i)\bвиктори\b|\bвы\s+айкта\b|\bви\s+айкта\b").unwrap(),
                "VIctory",
            ),
            (
                Regex::new(r"(?i)\bвиплеш\b|\bвиплэш\b|\bвы\s+плаш\b|\bви\s+плеш\b").unwrap(),
                "Whiplash",
            ),
            (Regex::new(r"(?i)\bгода\s+6\b").unwrap(), "GTA VI"),
        ]
    });

    let mut out = text.to_string();
    for (re, replacement) in fixes {
        out = re.replace_all(&out, *replacement).to_string();
    }

    // "Винда" usually means Windows, but in a CNF/Larp/Americas listing it is
    // Qwen's rendering of Leonida. Only rewrite it in that port context.
    if out.contains("CNF") || out.contains("Larp") || out.contains("Americas") {
        out = Regex::new(r"(?i)\bвинда\b")
            .unwrap()
            .replace_all(&out, "Leonida")
            .to_string();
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
    use super::{filter_hallucinations, fix_asr};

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
    fn fixes_frequent_asr_mishearings() {
        assert_eq!(fix_asr("курул и докер компас"), "curl и Docker Compose");
        assert_eq!(fix_asr("гонсулат"), "GONE.Fludd");
        assert_eq!(fix_asr("matkit и 21 switch"), "madk1d и 21 Savage");
        assert_eq!(fix_asr("биткёрт"), "биткоин");
        assert_eq!(fix_asr("Бэдгерд и Роллс Ройс"), "badCurt и Rolls-Royce");
        assert_eq!(fix_asr("Badgerd и Rolls Royce"), "badCurt и Rolls-Royce");
        assert_eq!(
            fix_asr("включи плейлист Bad Code"),
            "включи плейлист badCurt"
        );
        assert_eq!(fix_asr("Карвиз"), "Carviz");
        assert_eq!(
            fix_asr("какие сейчас топовые сборки порты для гта 6"),
            "какие сейчас топовые сборки-порты для GTA 6"
        );
        assert_eq!(
            fix_asr("какие сборки-порты GTA 6 на ПК, CNF или Leonida Americas"),
            "какие сборки-порты GTA 6 на ПК, CNF или Leonida Americas"
        );
        assert_eq!(
            fix_asr("сборки-порты GTA 6: СНФ, Ларп, Леонида, МАИКС"),
            "сборки-порты GTA 6: CNF, Larp, Leonida, Americas"
        );
        assert_eq!(
            fix_asr("какие порты для джетей шесть есть"),
            "какие порты для GTA 6 есть"
        );
        assert_eq!(
            fix_asr("CNF, Larp, винда, Americas, VIctory"),
            "CNF, Larp, Leonida, Americas, VIctory"
        );
        assert_eq!(fix_asr("винда и RTX 5090"), "винда и RTX 5090");
        assert_eq!(
            fix_asr("на АТЭК пять тысяч девяносто"),
            "на RTX пять тысяч девяносто"
        );
        assert_eq!(
            fix_asr("Включи песню Бад Керт Роллс Ройке Бедгерт и Carviz"),
            "Включи песню badCurt Rolls-Royce badCurt и Carviz"
        );
        assert_eq!(fix_asr("сборки ПК для GTA шесть"), "сборки ПК для GTA 6");
    }
}
