use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use futures_util::{StreamExt, future::join_all};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    config::{self, Config, LlmProvider},
    tools,
};

const MAX_TOOL_ROUNDS: usize = 5;
const MAX_HISTORY_MSGS: usize = 24;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LlmRoundMetrics {
    pub round: usize,
    pub ttft_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_sentence_ms: Option<u64>,
    pub total_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCallMetrics {
    pub name: String,
    pub duration_ms: u64,
    /// 1-based LLM round that requested this tool call.
    #[serde(default)]
    pub round: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vision_http_ms: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LlmTurnMetrics {
    pub rounds: Vec<LlmRoundMetrics>,
    pub tools: Vec<ToolCallMetrics>,
    #[serde(default)]
    pub started_media: bool,
    /// Model reasoning/thinking text captured from streaming deltas, if the
    /// provider exposes it (`reasoning_content`, `reasoning`, Anthropic thinking).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reasoning: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ToolMode {
    Auto,
    None,
}

#[derive(Clone)]
struct StreamSettings {
    mode: ToolMode,
    round: usize,
    gate_claims: bool,
    allow_negative_claims: bool,
    forced_tool: Option<String>,
}

#[derive(Default)]
struct Acc {
    id: String,
    name: String,
    args: String,
}

pub struct Call {
    pub id: String,
    pub name: String,
    pub args: String,
}

/// Synchronous hooks for streaming UIs, logging and TTS. The callbacks are
/// invoked from the async turn loop but must stay cheap and non-blocking.
pub struct TurnCallbacks<'a> {
    pub on_sentence: &'a (dyn Fn(&str) + Send + Sync),
    /// Raw streaming text deltas for immediate UI display (before sentence
    /// splitting/TTS).
    pub on_delta: &'a (dyn Fn(&str) + Send + Sync),
    /// Streaming model reasoning/thinking deltas (when the provider exposes
    /// them). Never spoken by TTS.
    pub on_reasoning: &'a (dyn Fn(&str) + Send + Sync),
    /// Human-readable current phase (label, detail) of the model/tool loop.
    pub on_status: &'a (dyn Fn(&str, &str) + Send + Sync),
    pub on_tool_started: &'a (dyn Fn(&str, &str) + Send + Sync),
    pub on_tool_finished: &'a (dyn Fn(&str, &str, &[tools::SourceLink]) + Send + Sync),
}

fn noop_sentence(_: &str) {}
fn noop_delta(_: &str) {}
fn noop_reasoning(_: &str) {}
fn noop_status(_: &str, _: &str) {}
fn noop_tool_started(_: &str, _: &str) {}
fn noop_tool_finished(_: &str, _: &str, _: &[tools::SourceLink]) {}

/// Wrap a potentially long await so it is dropped as soon as the turn is
/// interrupted. Atomic polling is enough for keyboard/barge cancellation and
/// avoids adding a second notification channel to every caller.
async fn cancellable<T>(
    interrupted: &AtomicBool,
    future: impl std::future::Future<Output = T>,
) -> Option<T> {
    tokio::select! {
        value = future => Some(value),
        _ = wait_for_interrupt(interrupted) => None,
    }
}

async fn wait_for_interrupt(interrupted: &AtomicBool) {
    while !interrupted.load(Ordering::Relaxed) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

impl TurnCallbacks<'static> {
    pub fn noop() -> Self {
        TurnCallbacks {
            on_sentence: &noop_sentence,
            on_delta: &noop_delta,
            on_reasoning: &noop_reasoning,
            on_status: &noop_status,
            on_tool_started: &noop_tool_started,
            on_tool_finished: &noop_tool_finished,
        }
    }
}

fn contains_dsml(text: &str) -> bool {
    text.contains("<|DSML|") || text.contains("<｜DSML｜")
}

/// Byte offset of the first `<` that starts a DSML opener or a partial opener
/// at the end of the buffer. The tail from there is held for the next delta so
/// a tag split across chunks never reaches TTS.
fn dsml_hold_start(text: &str) -> Option<usize> {
    const ASCII: &str = "<|DSML|";
    const FULL: &str = "<｜DSML｜";
    for (index, ch) in text.char_indices() {
        if ch != '<' {
            continue;
        }
        let rest = &text[index..];
        if rest.starts_with(ASCII) || rest.starts_with(FULL) {
            return Some(index);
        }
        if ASCII.starts_with(rest) || FULL.starts_with(rest) {
            return Some(index);
        }
    }
    None
}

struct Splitter {
    buf: String,
}

impl Splitter {
    fn new() -> Self {
        Splitter { buf: String::new() }
    }

    fn push(&mut self, delta: &str, say: &dyn Fn(&str)) {
        for ch in delta.chars() {
            let prev = self.buf.chars().last();
            self.buf.push(ch);
            let long = self.buf.chars().count() > 240;
            // Do not end a phrase on the dot inside "7.42" or "18.11.2026".
            let decimal_dot = ch == '.' && prev.is_some_and(|c| c.is_ascii_digit());
            // Long clauses are split at a punctuation mark followed by
            // whitespace so TTS can start before a huge sentence completes.
            let clause_end = ch.is_whitespace()
                && self.buf.chars().count() >= 95
                && self
                    .buf
                    .trim_end()
                    .chars()
                    .last()
                    .is_some_and(|c| matches!(c, ',' | ';' | ':' | '—'));
            if clause_end && self.buf.trim().chars().count() >= 20 {
                self.emit(say);
            } else if (matches!(ch, '.' | '!' | '?' | '…' | '\n') && !decimal_dot) || long {
                if self.buf.trim().chars().count() >= 8 {
                    self.emit(say);
                }
            }
        }
    }

    fn flush(&mut self, say: &dyn Fn(&str)) {
        self.emit(say);
    }

    fn emit(&mut self, say: &dyn Fn(&str)) {
        let mut text = std::mem::take(&mut self.buf);
        if let Some(hold) = dsml_hold_start(&text) {
            self.buf = text.split_off(hold);
        }
        let trimmed = text.trim();
        // Skip punctuation/emoji-only tails: Silero fails on empty input.
        if !trimmed.is_empty()
            && !contains_dsml(trimmed)
            && trimmed.chars().any(|c| c.is_alphanumeric())
        {
            say(trimmed);
        }
    }
}

/// DeepSeek occasionally returns tool calls as plain text in DSML format:
/// `<|DSML| calls> ... </|DSML| calls>`. Parse them so the tool actually runs
/// and the markup is never spoken by TTS.
fn parse_dsml_calls(content: &str) -> Vec<Call> {
    static INVOKE: OnceLock<Regex> = OnceLock::new();
    static PARAM: OnceLock<Regex> = OnceLock::new();

    // Some DeepSeek responses use full-width vertical bars (U+FF5C) in the
    // DSML tags, which breaks exact ASCII matching.
    let content = content.replace('｜', "|");
    let invoke = INVOKE.get_or_init(|| {
        Regex::new(r#"(?s)<\|DSML\|\s*invoke\s+name="([^"]+)">\s*(.*?)</\|DSML\|\s*invoke>"#)
            .unwrap()
    });
    let param = PARAM.get_or_init(|| {
        Regex::new(
            r#"(?s)<\|DSML\|\s*parameter\s+name="([^"]+)"[^>]*>\s*(.*?)</\|DSML\|\s*parameter>"#,
        )
        .unwrap()
    });

    let mut calls = Vec::new();
    for (index, capture) in invoke.captures_iter(&content).enumerate() {
        let name = capture[1].to_string();
        let body = &capture[2];
        let mut arguments = serde_json::Map::new();
        for argument in param.captures_iter(body) {
            let key = argument[1].to_string();
            let raw = argument[2].trim().to_string();
            let value = match raw.as_str() {
                "true" => json!(true),
                "false" => json!(false),
                _ => match raw.parse::<i64>() {
                    Ok(number) => json!(number),
                    Err(_) => json!(raw),
                },
            };
            arguments.insert(key, value);
        }
        calls.push(Call {
            id: format!("dsml_{index}"),
            name,
            args: serde_json::to_string(&Value::Object(arguments))
                .unwrap_or_else(|_| "{}".to_string()),
        });
    }
    calls
}

fn strip_dsml(content: &str) -> String {
    let content = content.replace('｜', "|");
    let Some(start) = content.find("<|DSML|") else {
        return content;
    };
    let end = content[start..]
        .rfind("</|DSML| calls>")
        .map(|offset| start + offset + "</|DSML| calls>".len())
        .unwrap_or(start);
    let before = content[..start].trim_end();
    let after = content.get(end..).unwrap_or("").trim_start();
    format!("{before}{after}").trim().to_string()
}

pub async fn run_turn(
    client: &reqwest::Client,
    cfg: &Config,
    history: &mut Vec<Value>,
    say: &(dyn Fn(&str) + Send + Sync),
    interrupted: &AtomicBool,
) -> Result<String> {
    let callbacks = TurnCallbacks {
        on_sentence: say,
        on_delta: &noop_delta,
        on_reasoning: &noop_reasoning,
        on_status: &noop_status,
        on_tool_started: &noop_tool_started,
        on_tool_finished: &noop_tool_finished,
    };
    run_turn_with_callbacks(client, cfg, history, &callbacks, interrupted).await
}

pub async fn run_turn_with_callbacks(
    client: &reqwest::Client,
    cfg: &Config,
    history: &mut Vec<Value>,
    callbacks: &TurnCallbacks<'_>,
    interrupted: &AtomicBool,
) -> Result<String> {
    run_turn_with_metrics(client, cfg, history, callbacks, interrupted)
        .await
        .0
}

fn call_starts_media(name: &str, raw_args: &str) -> bool {
    let args: Value = serde_json::from_str(raw_args).unwrap_or(Value::Null);
    match name {
        "play_music"
        | "play_playlist"
        | "play_playlist_track"
        | "mcp__spotify__play"
        | "mcp__spotify__playlist" => true,
        "play_set" => !args["queue_only"].as_bool().unwrap_or(false),
        "spotify_control" | "mcp__spotify__control" => {
            matches!(args["command"].as_str(), Some("resume" | "play"))
        }
        "media_control" => matches!(args["action"].as_str(), Some("play")),
        _ => false,
    }
}

/// Tools that perform a user-visible action rather than read-only research.
/// A later successful action call clears an earlier transient tool error so the
/// final answer is not falsely replaced with "tool returned an error".
fn is_action_tool(name: &str) -> bool {
    !matches!(
        name,
        "web_search"
            | "fetch_page"
            | "get_weather"
            | "get_time"
            | "system_info"
            | "see_screen"
            | "read_file"
            | "list_dir"
            | "pc_map"
    ) && !name.starts_with("mcp__filesystem")
}

/// Fresh-fact questions about versions, releases, builds, prices, or news
/// should start with a real web/GitHub lookup instead of model memory.
fn looks_like_fresh_fact_question(text: &str) -> bool {
    let lower = text.trim().to_lowercase().replace('ё', "е");
    if lower.is_empty() || looks_like_playback_command(text) {
        return false;
    }
    const LOCAL_ACTION: &[&str] = &[
        "погод",
        "weather",
        "громкост",
        "volume",
        "звук",
        "audio",
        "окн",
        "window",
        "монитор",
        "monitor",
        "файл",
        "file",
        "папк",
        "folder",
        "напомин",
        "таймер",
        "timer",
        "заметк",
        "note",
        "музык",
        "music",
        "спотиф",
        "spotify",
        "песн",
        "трек",
        "включ",
        "открой",
        "закрой",
        "перенес",
        "поставь",
        "запуст",
        "сделай",
        "напиши",
        "проводник",
        "буфер",
    ];
    if LOCAL_ACTION.iter().any(|word| lower.contains(word)) {
        return false;
    }
    const CUES: &[&str] = &[
        "актуальн",
        "последн",
        "свеж",
        "новост",
        "обнов",
        "верси",
        "релиз",
        "патч",
        "сборк",
        "статус",
        "работает ли",
        "жив ли",
        "живой",
        "вышл",
        "что нового",
        "я же тебе говорю",
        "ты же говорил",
        "а как же",
        "устарел",
        "неактуальн",
        "насчет",
        "насчёт",
        "сверь",
        "latest",
        "release",
        "version",
        "changelog",
        "patch notes",
        "status",
        "news",
        "update",
        "updates",
        "download",
        "price",
    ];
    CUES.iter().any(|cue| lower.contains(cue))
        || text
            .split_whitespace()
            .any(|word| word.chars().any(|ch| ch.is_ascii_digit()) && word.contains('.'))
}

fn looks_like_negative_result_claim(lower: &str, tokens: &[&str]) -> bool {
    if tokens.is_empty() {
        return false;
    }
    [
        "вне разрешенн",
        "вне разрешённ",
        "файл не найден",
        "такого файла нет",
        "такого файла не нашлось",
        "такого пути нет",
        "enoent",
        "access denied",
        "доступ запрещён",
        "доступ запрещен",
        "ничего не дал",
        "ничего не дала",
        "ничего не нашлось",
        "не удалось найти",
        "поиск не дал",
        "вернул ошибку",
        "вернула ошибку",
        "returned an error",
        "tool returned an error",
        "отказал",
        "не открыл",
        "не открыла",
        "не открылось",
        "не прочитан",
        "не прочитал",
        "не прочитала",
        "не прочитано",
        "не вышло",
        "не получилось",
        "не удалось",
        "не смог",
        "не смогла",
        "не запускал",
        "не включал",
        "ничего не открыл",
        "ничего не запустил",
        "выдал список",
        "попросил уточнить",
        "доступ только",
        "такого приложения нет",
        "такого приложения не нашлось",
        "open_app его не наш",
        "open_app не наш",
        "не найден",
        "не найдена",
        "не найдено",
        "не найдены",
        "не найдётся",
        "страница недоступна",
        "сервер недоступен",
        "недоступн",
        "not found",
        "http 404",
        "http 500",
        "http 502",
        "http 503",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
        || lower.starts_with("не нашёл")
        || lower.starts_with("не нашел")
        || lower.starts_with("не нашлось")
        || lower.starts_with("не нашла")
        || tokens.iter().take(3).any(|token| {
            matches!(
                *token,
                "поиск" | "нашёл" | "нашел" | "нашла" | "нашлось" | "нашлись"
            )
        }) && ["не дал", "не дала", "ничего", "не наш", "нет", "пусто"]
            .iter()
            .any(|needle| lower.contains(needle))
}

/// A status sentence that claims an action/tool call/result already happened
/// without a tool result behind it. Long narrative sentences and normal
/// answers deliberately do not match.
fn looks_like_unbacked_action_claim(text: &str) -> bool {
    let lower = text.to_lowercase().replace('ё', "е");
    let tokens: Vec<&str> = lower
        .split(|ch: char| !ch.is_alphanumeric())
        .filter(|token| !token.is_empty())
        .collect();
    if tokens.is_empty() {
        return false;
    }

    let starts_with_tool_claim = tokens.iter().take(4).any(|token| {
        matches!(
            *token,
            "вызвал" | "вызывал" | "вызываю" | "запросил" | "запрашиваю" | "обратился"
        )
    });
    let tool_result_claim = (lower.contains("инструмент")
        && [
            "отказал",
            "ответил",
            "вернул",
            "сообщил",
            "не нашёл",
            "не нашел",
            "не сработал",
            "выдал",
        ]
        .iter()
        .any(|needle| lower.contains(needle)))
        || (lower.contains("mcp")
            && ["отказал", "ответил", "вернул", "не нашёл", "не нашел"]
                .iter()
                .any(|needle| lower.contains(needle)));
    let negative_result_claim = looks_like_negative_result_claim(&lower, &tokens);
    if starts_with_tool_claim || tool_result_claim || negative_result_claim {
        return true;
    }

    if tokens.len() > 10 {
        return false;
    }

    let mut start = 0;
    while start < tokens.len()
        && matches!(
            tokens[start],
            "я" | "уже"
                | "все"
                | "готово"
                | "так"
                | "вот"
                | "ну"
                | "да"
                | "ок"
                | "окей"
                | "конечно"
                | "хорошо"
                | "ладно"
                | "понял"
                | "принял"
        )
    {
        start += 1;
    }
    let Some(first) = tokens.get(start) else {
        return false;
    };

    const ACTION_STEMS: &[&str] = &[
        "открыл",
        "закрыл",
        "свернул",
        "развернул",
        "перенес",
        "перевел",
        "поставил",
        "включил",
        "выключил",
        "врубил",
        "перемотал",
        "записал",
        "поменял",
        "сделал",
        "нажал",
        "переключил",
        "запустил",
        "запуска",
        "перезапустил",
        "убавил",
        "прибавил",
        "увеличил",
        "уменьшил",
        "отправил",
        "сохранил",
        "проверил",
        "посмотрел",
        "глянул",
        "скачал",
        "удалил",
        "создал",
        "добавил",
        "убрал",
        "сменил",
        "настроил",
        "загрузил",
        "вывел",
        "написал",
        "почистил",
        "исправил",
        "установил",
        // Present/future promises are just as unbacked as past-tense claims.
        "открыва",
        "открою",
        "закрыва",
        "закрою",
        "сверну",
        "разверну",
        "включа",
        "включу",
        "выключа",
        "выключу",
        "врублю",
        "перемот",
        "запишу",
        "записыва",
        "поменяю",
        "сделаю",
        "нажму",
        "переключу",
        "запущу",
        "переведу",
        "поставлю",
        "ставлю",
        "проверя",
        "проверю",
        "посмотрю",
        "гляну",
    ];
    if ACTION_STEMS.iter().any(|stem| first.starts_with(stem)) {
        return true;
    }

    // Promises such as "Сейчас проверю" only count when they lead the
    // sentence; a mention of checking later in a longer answer is fine.
    if matches!(*first, "сейчас" | "секунду" | "секундочку" | "минуту")
    {
        return tokens[start + 1..].iter().take(2).any(|token| {
            ["провер", "глян", "посмотр", "откро", "запущ"]
                .iter()
                .any(|stem| token.starts_with(stem))
        });
    }

    if first.starts_with("громкост") && tokens.get(start + 1) == Some(&"на") {
        return true;
    }

    let has = |stem: &str| tokens.iter().any(|token| token.starts_with(stem));
    (has("поменял") && has("местами")) || (has("записал") && has("буфер"))
}

/// The gate is only useful when the user actually asked for an action. A story
/// can legitimately start with "Я открыл дверь..." and must not be delayed.
fn looks_like_action_request(text: &str) -> bool {
    let lower = text.to_lowercase().replace('ё', "е");
    const ACTION_ROOTS: &[&str] = &[
        "откр",
        "закр",
        "сверн",
        "разверн",
        "перенес",
        "перевед",
        "перемот",
        "запиш",
        "запис",
        "постав",
        "включ",
        "выключ",
        "вруб",
        "запуст",
        "сдела",
        "поменя",
        "найд",
        "покаж",
        "провер",
        "глян",
        "посмотр",
        "скача",
        "удал",
        "созда",
        "переключ",
        "настро",
        "добав",
        "убер",
        "увелич",
        "убав",
        "прибав",
        "смен",
        "перезапуст",
        "загруз",
        "вывед",
        "отправ",
        "напиш",
        "сохран",
        "почист",
        "исправ",
        "проч",
        "вызов",
        "использ",
        "узна",
        "выясн",
        "подсчит",
    ];
    lower
        .split(|ch: char| !ch.is_alphanumeric())
        .filter(|token| !token.is_empty())
        .take(6)
        .any(|token| ACTION_ROOTS.iter().any(|root| token.starts_with(root)))
}

fn last_user_text(history: &[Value]) -> &str {
    history
        .iter()
        .rev()
        .find(|message| message["role"] == "user")
        .and_then(|message| message["content"].as_str())
        .unwrap_or("")
}

fn corrective_instruction(held: &[String]) -> String {
    let claim = held.join(" ");
    format!(
        "[ПРОВЕРКА ДЕЙСТВИЯ] Ты ответил: «{}». Но tool_calls = 0: ни один инструмент \
         не вызывался, действие НЕ выполнено. Немедленно вызови настоящий инструмент \
         (open_url для сайтов и страниц, spotify_control для Spotify, window_control, \
         clipboard, mcp__filesystem__read_text_file и т.д.) с корректными аргументами. \
         Не утверждай, что инструмент вызван, отказал или что-то вернул, пока tool_calls = 0. \
         Не пиши вступительных фраз и не повторяй обещание. Если выполнить невозможно — \
         честно скажи, что не можешь.",
        truncate(&claim, 300)
    )
}

fn open_app_outcome_failed(output: &str) -> bool {
    output.starts_with("Ошибка инструмента")
        || output.starts_with("Не нашёл")
        || output.starts_with("Уточни")
}

fn is_negated_before(text: &str, index: usize) -> bool {
    let prefix = &text[..index];
    let tail: Vec<&str> = prefix.split_whitespace().rev().take(4).collect();
    tail.iter()
        .any(|word| matches!(*word, "не" | "без" | "not" | "without" | "no"))
}

fn positive_mcp_mention(lower: &str) -> bool {
    lower
        .match_indices("mcp")
        .any(|(index, _)| !is_negated_before(lower, index))
}

fn requested_tool_name(user_request: &str, available: &[String]) -> Option<String> {
    let lower = user_request.to_lowercase().replace('ё', "е");
    let find = |name: &str| {
        available
            .iter()
            .find(|known| known.eq_ignore_ascii_case(name))
            .cloned()
    };
    let mut by_length: Vec<&String> = available.iter().collect();
    by_length.sort_by_key(|name| std::cmp::Reverse(name.len()));
    for name in by_length {
        let lower_name = name.to_lowercase();
        let explicit_shape = lower_name.starts_with("mcp__") || lower_name.contains('_');
        if !explicit_shape {
            continue;
        }
        let matched = lower.match_indices(&lower_name).any(|(start, _)| {
            let before = lower[..start].chars().next_back();
            let after = lower[start + lower_name.len()..].chars().next();
            let boundary =
                |ch: Option<char>| ch.is_none_or(|ch| !(ch.is_ascii_alphanumeric() || ch == '_'));
            boundary(before) && boundary(after) && !is_negated_before(&lower, start)
        });
        if matched {
            return Some(name.clone());
        }
    }
    static TOOL_CAPTURE: OnceLock<Regex> = OnceLock::new();
    let tool_regex = TOOL_CAPTURE
        .get_or_init(|| Regex::new(r#"(?:инструмент|tool)\s+[`"']?(mcp__[a-z0-9_-]+)"#).unwrap());
    if let Some(captures) = tool_regex.captures(&lower)
        && let Some(matched) = captures.get(1)
        && !is_negated_before(&lower, matched.start())
        && let Some(found) = find(matched.as_str())
    {
        return Some(found);
    }

    if !positive_mcp_mention(&lower) {
        if ["открой", "открыть", "запусти", "запустить"]
            .iter()
            .any(|verb| {
                lower
                    .match_indices(verb)
                    .any(|(index, _)| !is_negated_before(&lower, index))
            })
            && ["приложение", "программ", "приложен"]
                .iter()
                .any(|needle| lower.contains(needle))
            && let Some(found) = find("open_app")
        {
            return Some(found);
        }
        return None;
    }
    if lower.contains("filesystem") || lower.contains("файлов") {
        if (lower.contains("разреш") || lower.contains("allowed"))
            && let Some(found) = find("mcp__filesystem__list_allowed_directories")
        {
            return Some(found);
        }
        if ["прочи", "прочт", "содержим", "read"]
            .iter()
            .any(|needle| lower.contains(needle))
            && let Some(found) = find("mcp__filesystem__read_text_file")
        {
            return Some(found);
        }
        if ["список", "директор", "list"]
            .iter()
            .any(|needle| lower.contains(needle))
            && let Some(found) = find("mcp__filesystem__list_directory")
                .or_else(|| find("mcp__filesystem__list_allowed_directories"))
        {
            return Some(found);
        }
    }
    if lower.contains("spotify") {
        let mapped = if ["статус", "status", "играет", "сейчас"]
            .iter()
            .any(|needle| lower.contains(needle))
        {
            "mcp__spotify__status"
        } else if ["найд", "поиск", "search"]
            .iter()
            .any(|needle| lower.contains(needle))
        {
            "mcp__spotify__search"
        } else if ["плейлист", "playlist"]
            .iter()
            .any(|needle| lower.contains(needle))
        {
            "mcp__spotify__playlist"
        } else if ["очеред", "queue"]
            .iter()
            .any(|needle| lower.contains(needle))
        {
            "mcp__spotify__queue"
        } else if ["устройств", "devices"]
            .iter()
            .any(|needle| lower.contains(needle))
        {
            "mcp__spotify__devices"
        } else if [
            "пауз",
            "стоп",
            "останов",
            "pause",
            "control",
            "переключ",
            "перемот",
        ]
        .iter()
        .any(|needle| lower.contains(needle))
        {
            "mcp__spotify__control"
        } else if ["включ", "постав", "играй", "play"]
            .iter()
            .any(|needle| lower.contains(needle))
        {
            "mcp__spotify__play"
        } else {
            ""
        };
        if !mapped.is_empty()
            && let Some(found) = find(mapped)
        {
            return Some(found);
        }
    }
    None
}

#[derive(Default)]
struct SentenceGate {
    hold: bool,
    held: Vec<String>,
}

impl SentenceGate {
    fn feed(
        &mut self,
        sentence: &str,
        check_claim: bool,
        allow_negative_claims: bool,
        say: &dyn Fn(&str),
    ) {
        if self.hold {
            self.held.push(sentence.to_string());
            return;
        }
        let lower = sentence.to_lowercase().replace('ё', "е");
        let tokens: Vec<&str> = lower
            .split(|ch: char| !ch.is_alphanumeric())
            .filter(|token| !token.is_empty())
            .collect();
        let negative = looks_like_negative_result_claim(&lower, &tokens);
        if check_claim
            && looks_like_unbacked_action_claim(sentence)
            && !(allow_negative_claims && negative)
        {
            self.hold = true;
            self.held.push(sentence.to_string());
        } else {
            say(sentence);
        }
    }

    fn finish(self) -> Option<Vec<String>> {
        if self.held.is_empty() {
            None
        } else {
            Some(self.held)
        }
    }
}

struct StreamOutcome {
    content: String,
    reasoning: String,
    calls: Vec<Call>,
    metrics: LlmRoundMetrics,
    held: Option<Vec<String>>,
}

/// Extract a reasoning/thinking text fragment from an OpenAI-compatible SSE
/// delta (DeepSeek/OpenCode use `reasoning_content`; other gateways use
/// `reasoning`, `thinking` or `analysis`).
fn reasoning_delta(delta: &Value) -> Option<&str> {
    for key in ["reasoning_content", "reasoning", "thinking", "analysis"] {
        if let Some(text) = delta.get(key).and_then(Value::as_str)
            && !text.is_empty()
        {
            return Some(text);
        }
    }
    None
}

fn append_reasoning(target: &mut String, fragment: &str) {
    let fragment = fragment.trim();
    if fragment.is_empty() {
        return;
    }
    if !target.is_empty() {
        target.push_str("\n\n");
    }
    let remaining = 12_000usize.saturating_sub(target.chars().count());
    if remaining > 0 {
        target.extend(fragment.chars().take(remaining));
    }
}

/// Playback commands ("включи X", "поставь X", "переключи X") must use
/// music/action tools directly; forbid wasting a round on web search or
/// opening a browser for them.
fn looks_like_playback_command(user_request: &str) -> bool {
    let lower = user_request.trim().to_lowercase().replace('ё', "е");
    if lower.is_empty() {
        return false;
    }
    let tokens: Vec<&str> = lower
        .split(|ch: char| !ch.is_alphanumeric())
        .filter(|token| !token.is_empty())
        .collect();
    let mut index = 0;
    while index < tokens.len()
        && matches!(
            tokens[index],
            "джарвис" | "а" | "ну" | "давай" | "теперь" | "пожалуйста" | "please"
        )
    {
        index += 1;
    }
    let Some(verb) = tokens.get(index) else {
        return false;
    };
    if !matches!(
        *verb,
        "включи"
            | "включить"
            | "поставь"
            | "поставить"
            | "вруби"
            | "переключи"
            | "переключить"
            | "сыграй"
            | "играй"
            | "play"
    ) {
        return false;
    }
    // Factual/news/search requests may legitimately start with "включи ...".
    const NON_MEDIA: &[&str] = &[
        "новост",
        "погод",
        "курс",
        "цен",
        "факт",
        "информац",
        "расскаж",
        "объясн",
        "что такое",
        "найди",
        "покажи",
        "рецепт",
        "совет",
        "анекдот",
        "цитат",
        "будильник",
        "таймер",
        "напомин",
        "свет",
        "файл",
        "папк",
        "сайт",
        "страниц",
        "браузер",
        "приложен",
        "ролик",
        "видео",
        "ютуб",
        "youtube",
        "клип",
        "фильм",
        "сериал",
        "video",
    ];
    !NON_MEDIA.iter().any(|word| lower.contains(word))
}

fn is_music_play_tool(name: &str) -> bool {
    matches!(
        name,
        "play_music"
            | "play_playlist"
            | "play_set"
            | "spotify_queue"
            | "mcp__spotify__play"
            | "mcp__spotify__playlist"
            | "mcp__spotify__queue"
    )
}

/// Pass the original user phrase to music tools so their universal resolver
/// can extract artist/title hints ("X — это Y", "трек X артиста Y") even when
/// the model simplified the call arguments.
fn with_user_query_arg(raw_args: &str, user_request: &str) -> String {
    let mut value: Value = serde_json::from_str(raw_args).unwrap_or_else(|_| json!({}));
    if let Some(map) = value.as_object_mut()
        && !map.contains_key("user_query")
        && !user_request.trim().is_empty()
    {
        map.insert("user_query".to_string(), json!(user_request));
    }
    serde_json::to_string(&value).unwrap_or_else(|_| raw_args.to_string())
}

pub async fn run_turn_with_metrics(
    client: &reqwest::Client,
    cfg: &Config,
    history: &mut Vec<Value>,
    callbacks: &TurnCallbacks<'_>,
    interrupted: &AtomicBool,
) -> (Result<String>, LlmTurnMetrics) {
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut tool_notes: Vec<String> = Vec::new();
    let mut web_search_calls = 0usize;
    let user_request = last_user_text(history).to_string();
    let playback_command = looks_like_playback_command(&user_request);
    let mut metrics = LlmTurnMetrics::default();
    let action_request = looks_like_action_request(last_user_text(history));
    let fresh_fact_request = looks_like_fresh_fact_question(&user_request);
    let available_tools: Vec<String> = tools::schema_for(cfg)
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item["function"]["name"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let explicit_tool = requested_tool_name(&user_request, &available_tools);
    let forced_initial_tool = explicit_tool.clone().or_else(|| {
        (fresh_fact_request && available_tools.iter().any(|name| name == "web_search"))
            .then(|| "web_search".to_string())
    });
    let mentions_mcp = user_request.to_lowercase().contains("mcp");
    let mcp_only_turn = explicit_tool
        .as_deref()
        .is_some_and(|name| name.starts_with("mcp__"))
        || (mentions_mcp && action_request);
    if let Some(tool) = &explicit_tool
        && cfg.debug
    {
        eprintln!(
            "[{}] [llm] explicit tool request: {tool}",
            config::log_timestamp()
        );
    }
    let mut corrective_pending = false;
    let mut corrective_used = false;
    let mut open_app_failed = false;
    let mut tool_error_seen = false;
    let mut action_success_seen = false;

    // Let the model pick and chain tools. Only the final safety round forbids
    // calls so the turn always ends with a spoken answer.
    for round in 0..MAX_TOOL_ROUNDS {
        if interrupted.load(Ordering::Relaxed) {
            return (Err(anyhow::anyhow!("interrupted")), metrics);
        }
        let mode = round_mode(round);
        let final_round = mode == ToolMode::None;
        let (status_label, status_detail) = if round == 0 {
            ("Думаю", "Понимаю запрос…")
        } else {
            let used_information_tools = tool_notes.iter().any(|note| {
                note.starts_with("web_search")
                    || note.starts_with("fetch_page")
                    || note.starts_with("get_weather")
                    || note.starts_with("see_screen")
            });
            if used_information_tools {
                (
                    "Анализирую результаты",
                    "Изучаю найденные источники и формирую ответ…",
                )
            } else {
                ("Обрабатываю результат", "Формирую ответ…")
            }
        };
        (callbacks.on_status)(status_label, status_detail);
        if final_round {
            // Some models return an empty message when tools are forbidden but
            // the history ends with tool results. Ask for the summary directly.
            history.push(json!({
                "role": "user",
                "content": "Ответь пользователю по уже найденным данным. Не вызывай инструменты."
            }));
        }

        // Gate the first answer to an action request and any follow-up after a
        // failed action, so a model cannot claim success it never achieved.
        let gate_claims = action_request
            && (round == 0
                || corrective_pending
                || open_app_failed
                || (tool_error_seen && !action_success_seen));
        // After a real tool error an honest "not found / access denied" answer
        // is backed by that result. Keep guarding false success claims only,
        // including mixed batches where some calls succeeded and others failed.
        let allow_negative_claims = open_app_failed || tool_error_seen;
        let streamed = stream_once(
            client,
            cfg,
            history,
            callbacks.on_sentence,
            callbacks.on_delta,
            callbacks.on_reasoning,
            interrupted,
            StreamSettings {
                mode,
                round: round + 1,
                gate_claims,
                allow_negative_claims,
                forced_tool: if round == 0 {
                    forced_initial_tool.clone()
                } else if corrective_pending {
                    explicit_tool.clone()
                } else {
                    None
                },
            },
        )
        .await;
        if final_round {
            history.pop();
        }
        if corrective_pending {
            history.pop();
            corrective_pending = false;
        }
        let StreamOutcome {
            content,
            reasoning: round_reasoning,
            calls,
            metrics: round_metrics,
            held,
        } = match streamed {
            Ok(outcome) => outcome,
            Err(err) => return (Err(err), metrics),
        };
        append_reasoning(&mut metrics.reasoning, &round_reasoning);
        if cfg.debug && !round_reasoning.trim().is_empty() {
            eprintln!(
                "[{}] [llm] round {} reasoning: {} chars",
                config::log_timestamp(),
                round + 1,
                round_reasoning.chars().count()
            );
        }
        metrics.rounds.push(round_metrics);
        let held_claim = held.is_some();
        if held_claim && cfg.debug {
            let claim = held.as_deref().unwrap_or(&[]).join(" ");
            eprintln!(
                "[{}] [llm] held unbacked action claim: {}",
                config::log_timestamp(),
                truncate(&claim, 160)
            );
        }

        if calls.is_empty() || final_round {
            // A claim that never reached TTS because no tool backed it must
            // not be stored as the assistant answer either.
            if held_claim {
                if !final_round && !corrective_used {
                    corrective_used = true;
                    corrective_pending = true;
                    history.push(json!({
                        "role": "user",
                        "content": corrective_instruction(held.as_deref().unwrap_or(&[]))
                    }));
                    continue;
                }
                let final_text =
                    "Не получилось выполнить действие — инструмент вернул ошибку или не был вызван."
                        .to_string();
                (callbacks.on_sentence)(&final_text);
                history.push(json!({"role": "assistant", "content": final_text}));
                compact_history(history, &tool_notes);
                return (Ok(final_text), metrics);
            }
            let final_text = if content.trim().is_empty() {
                "Не удалось получить ответ по найденным данным.".to_string()
            } else {
                content
            };
            history.push(json!({"role": "assistant", "content": final_text}));
            compact_history(history, &tool_notes);
            return (Ok(final_text), metrics);
        }

        let calls_json: Vec<Value> = calls
            .iter()
            .map(|c| {
                json!({
                    "id": c.id,
                    "type": "function",
                    "function": {"name": c.name, "arguments": c.args}
                })
            })
            .collect();

        // Never feed discarded pre-tool filler back to the model.
        history.push(json!({
            "role": "assistant",
            "content": if held_claim || content.is_empty() { Value::Null } else { json!(content) },
            "tool_calls": calls_json
        }));

        macro_rules! push_tool_result {
            ($call:expr, $result:expr) => {{
                let call = $call;
                let result: String = $result;
                let preview = result.lines().next().unwrap_or("");
                tool_notes.push(format!("{} -> {}", call.name, truncate(preview, 120)));
                history.push(json!({
                    "role": "tool",
                    "tool_call_id": call.id,
                    "content": result
                }));
            }};
        }

        macro_rules! finish_tool_call {
            ($call:expr, $outcome:expr) => {{
                let call = $call;
                let outcome = $outcome;
                let preview = outcome.output.lines().next().unwrap_or("");
                let summary = match (outcome.capture_ms, outcome.vision_http_ms) {
                    (Some(cap), Some(http)) => format!(
                        "{} ({}ms: capture={}ms, vision_http={}ms)",
                        truncate(preview, 100),
                        outcome.duration_ms,
                        cap,
                        http
                    ),
                    _ => format!("{} ({}ms)", truncate(preview, 120), outcome.duration_ms),
                };
                (callbacks.on_tool_finished)(&call.name, &summary, &outcome.sources);
                if cfg.debug {
                    match (outcome.capture_ms, outcome.vision_http_ms) {
                        (Some(cap), Some(http)) => eprintln!(
                            "[{}] [tool] {} finished in {}ms (capture_ms={}ms, vision_http_ms={}ms)",
                            config::log_timestamp(),
                            call.name,
                            outcome.duration_ms,
                            cap,
                            http
                        ),
                        _ => eprintln!(
                            "[{}] [tool] {} finished in {}ms",
                            config::log_timestamp(),
                            call.name,
                            outcome.duration_ms
                        ),
                    }
                }
                metrics.tools.push(ToolCallMetrics {
                    name: call.name.clone(),
                    duration_ms: outcome.duration_ms,
                    round: round + 1,
                    capture_ms: outcome.capture_ms,
                    vision_http_ms: outcome.vision_http_ms,
                });
                let failed = outcome.output.starts_with("Ошибка инструмента");
                let open_failed =
                    call.name == "open_app" && open_app_outcome_failed(&outcome.output);
                if failed || open_failed {
                    tool_error_seen = true;
                    if call.name == "open_app" {
                        open_app_failed = true;
                    }
                } else if is_action_tool(&call.name) {
                    action_success_seen = true;
                }
                if !failed && call_starts_media(&call.name, &call.args) {
                    metrics.started_media = true;
                }
                if call.name == "web_search"
                    && !outcome.output.starts_with("Поиск не дал")
                    && !failed
                {
                    web_search_calls = web_search_calls.saturating_add(1);
                }
                tool_notes.push(format!("{} -> {}", call.name, truncate(preview, 120)));
                history.push(json!({
                    "role": "tool",
                    "tool_call_id": call.id,
                    "content": outcome.output
                }));
            }};
        }

        let mut index = 0;
        while index < calls.len() {
            if interrupted.load(Ordering::Relaxed) {
                return (Err(anyhow::anyhow!("interrupted")), metrics);
            }
            let call = &calls[index];
            let key = format!("{}:{}", call.name, call.args.trim().to_lowercase());
            let blocked_browser_for_playback = playback_command
                && matches!(call.name.as_str(), "web_search" | "fetch_page" | "open_url");
            let blocked_mcp_bypass = mcp_only_turn && !call.name.starts_with("mcp__");
            let blocked_open_app_fallback = open_app_failed
                && matches!(call.name.as_str(), "open_app" | "run_command" | "open_url");
            let immediate = if blocked_open_app_fallback {
                Some("open_app уже завершился ошибкой в этом ходе. Не подменяй запрошенное приложение другим, не ищи обходные пути через run_command/open_url и не утверждай, что запуск выполнен. Сообщи ошибку open_app и попроси уточнить путь или название.".to_string())
            } else if blocked_mcp_bypass {
                Some("Пользователь явно попросил использовать MCP. Не обходи отказ или ограничение MCP другими инструментами (read_file, list_dir, run_command, open_url, web_search и т.п.). Сообщи пользователю результат или ограничение именно MCP-инструмента.".to_string())
            } else if blocked_browser_for_playback {
                Some("Не используй web_search, fetch_page или open_url для команд включения музыки и управления воспроизведением. Сразу вызови play_music или mcp__spotify__play (или spotify_control для паузы/переключения) с названием из просьбы пользователя; если трек не нашёлся — уточни у пользователя.".to_string())
            } else if call.name == "web_search" && web_search_calls >= 2 {
                // Allow up to two distinct searches per turn (e.g. verifying two
                // named projects or a follow-up), then force an answer from the
                // results already collected.
                Some("Поиск уже выполнялся дважды в этом ходе. Используй полученные результаты и ответь пользователю; не вызывай web_search повторно.".to_string())
            } else if !seen.insert(key) {
                Some("Этот запрос уже выполнялся в текущем ходе. Используй уже полученные данные и ответь пользователю.".to_string())
            } else {
                None
            };
            if let Some(result) = immediate {
                push_tool_result!(call, result);
                index += 1;
                continue;
            }

            let call_args = if call.name == "web_search" || is_music_play_tool(&call.name) {
                with_user_query_arg(&call.args, &user_request)
            } else {
                call.args.clone()
            };

            if is_parallel_safe_tool(&call.name) {
                // Execute consecutive independent calls together (for example
                // three open_url calls with URL verification). Side-effecting
                // and stateful tools continue to run sequentially in order.
                let mut batch: Vec<(usize, &Call, String)> = Vec::new();
                let mut cursor = index;
                while cursor < calls.len() {
                    let next = &calls[cursor];
                    if !is_parallel_safe_tool(&next.name) {
                        break;
                    }
                    if playback_command && matches!(next.name.as_str(), "fetch_page" | "open_url") {
                        break;
                    }
                    if mcp_only_turn && !next.name.starts_with("mcp__") {
                        break;
                    }
                    if open_app_failed
                        && matches!(next.name.as_str(), "open_app" | "run_command" | "open_url")
                    {
                        break;
                    }
                    if cursor > index {
                        let next_key = format!("{}:{}", next.name, next.args.trim().to_lowercase());
                        if seen.contains(&next_key) {
                            break;
                        }
                        seen.insert(next_key);
                    }
                    let args = if cursor == index {
                        call_args.clone()
                    } else {
                        next.args.clone()
                    };
                    batch.push((cursor, next, args));
                    cursor += 1;
                }

                for (_, call, args) in &batch {
                    (callbacks.on_tool_started)(&call.name, &tool_started_detail(&call.name, args));
                }
                let outcomes = join_all(batch.iter().map(|(_, call, args)| {
                    let name = call.name.clone();
                    let args = args.clone();
                    async move {
                        cancellable(interrupted, tools::execute_timed(client, cfg, &name, &args))
                            .await
                    }
                }))
                .await;
                if outcomes.iter().any(Option::is_none) {
                    return (Err(anyhow::anyhow!("interrupted")), metrics);
                }
                for ((_, call, _), outcome) in batch.iter().zip(outcomes.into_iter().flatten()) {
                    finish_tool_call!(call, outcome);
                }
                index = cursor;
                continue;
            }

            (callbacks.on_tool_started)(&call.name, &tool_started_detail(&call.name, &call_args));
            let outcome = match cancellable(
                interrupted,
                tools::execute_timed(client, cfg, &call.name, &call_args),
            )
            .await
            {
                Some(outcome) => outcome,
                None => return (Err(anyhow::anyhow!("interrupted")), metrics),
            };
            finish_tool_call!(call, outcome);
            index += 1;
        }
    }

    unreachable!("the final round always returns without tool calls")
}

fn round_mode(round: usize) -> ToolMode {
    if round + 1 >= MAX_TOOL_ROUNDS {
        ToolMode::None
    } else {
        ToolMode::Auto
    }
}

/// Read-only/opening tools that do not mutate JARVIS or shared interactive
/// state can run concurrently; stateful tools stay in request order.
fn is_parallel_safe_tool(name: &str) -> bool {
    matches!(
        name,
        "open_url"
            | "fetch_page"
            | "get_weather"
            | "get_time"
            | "system_info"
            | "read_file"
            | "list_dir"
            | "spotify_control"
            | "mcp__spotify__control"
            | "media_control"
    )
}

/// Short human-readable argument shown while a tool is running. Only search
/// tools need it; the voice loop stays quiet for everything else.
fn tool_started_detail(name: &str, raw_args: &str) -> String {
    let args: Value = serde_json::from_str(raw_args).unwrap_or(Value::Null);
    match name {
        "web_search" => args["query"].as_str().unwrap_or("").trim().to_string(),
        "fetch_page" | "open_url" => args["url"].as_str().unwrap_or("").trim().to_string(),
        _ => String::new(),
    }
}

const TOOL_NOTE_MARKER: &str = "[Tools]";
const MAX_TOOL_NOTES: usize = 8;

fn split_tool_notes(content: &str) -> (&str, Option<&str>) {
    if let Some(position) = content.find("\n\n[Tools]\n") {
        return (&content[..position], Some(&content[position + 2..]));
    }
    if content.starts_with("[Tools]\n") {
        return ("", Some(content));
    }
    (content, None)
}

fn system_tool_note(message: &Value) -> Option<String> {
    let content = message["content"].as_str()?;
    split_tool_notes(content).1.map(str::to_string)
}

/// Carry the rolling tool summary from the previous turn's system message to
/// the freshly rebuilt system prompt. Assistant history stays free of tool
/// scaffolding and confirmations.
pub fn carry_tool_context(previous: Option<&Value>, mut system: Value) -> Value {
    let Some(note) = previous.and_then(system_tool_note) else {
        return system;
    };
    let base = system["content"].as_str().unwrap_or("").trim_end();
    system["content"] = json!(format!("{base}\n\n{note}"));
    system
}

/// Keep the dialogue and fold finished tool scaffolding into the initial
/// system message. Raw `tool` messages are never kept, so the history stays
/// valid for OpenAI-compatible APIs (a `tool` message must follow its assistant
/// `tool_calls` message in the same turn).
fn compact_history(history: &mut Vec<Value>, tool_notes: &[String]) {
    let mut existing = existing_tool_notes(history);
    let mut system: Vec<Value> = Vec::new();
    let mut convo: Vec<Value> = Vec::new();

    for msg in history.iter() {
        match msg["role"].as_str().unwrap_or("") {
            "system" => {
                let content = msg["content"].as_str().unwrap_or("");
                // Pure legacy tool-note systems are folded into index 0.
                if split_tool_notes(content).0.trim().is_empty() {
                    continue;
                }
                system.push(msg.clone());
            }
            "user" => convo.push(msg.clone()),
            "assistant" => {
                let has_calls = msg.get("tool_calls").is_some();
                let has_text = msg["content"]
                    .as_str()
                    .is_some_and(|text| !text.trim().is_empty());
                if !has_calls && has_text {
                    convo.push(msg.clone());
                }
            }
            _ => {}
        }
    }

    existing.extend(tool_notes.iter().cloned());
    if existing.len() > MAX_TOOL_NOTES {
        existing.drain(..existing.len() - MAX_TOOL_NOTES);
    }
    if !existing.is_empty() {
        let note = format!(
            "{TOOL_NOTE_MARKER}\n{}",
            existing
                .iter()
                .map(|entry| format!("- {entry}"))
                .collect::<Vec<_>>()
                .join("\n")
        );
        if let Some(first) = system.first_mut() {
            let content = first["content"].as_str().unwrap_or("").to_string();
            let base = split_tool_notes(&content).0.trim_end();
            first["content"] = json!(if base.is_empty() {
                note
            } else {
                format!("{base}\n\n{note}")
            });
        } else {
            system.push(json!({"role": "system", "content": note}));
        }
    }

    if convo.len() > MAX_HISTORY_MSGS {
        let excess = convo.len() - MAX_HISTORY_MSGS;
        convo.drain(..excess);
    }
    while convo.first().is_some_and(|msg| msg["role"] != "user") {
        convo.remove(0);
    }

    history.clear();
    history.extend(system);
    history.extend(convo);
}

fn existing_tool_notes(system: &[Value]) -> Vec<String> {
    system
        .iter()
        .filter_map(system_tool_note)
        .flat_map(|note| {
            note.lines()
                .skip(1)
                .filter_map(|line| line.strip_prefix("- ").map(str::to_string))
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Anthropic Messages API tool schema derived from the OpenAI function schema.
fn anthropic_tools(cfg: &Config, mode: ToolMode) -> Value {
    if mode == ToolMode::None {
        return Value::Null;
    }
    anthropic_tools_from(&tools::schema_for(cfg))
}

fn anthropic_tools_from(schema: &Value) -> Value {
    let tools: Vec<Value> = schema
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let function = item.get("function")?;
                    Some(json!({
                        "name": function.get("name")?.clone(),
                        "description": function.get("description").cloned().unwrap_or(Value::String(String::new())),
                        "input_schema": function.get("parameters").cloned().unwrap_or_else(|| json!({"type": "object", "properties": {}})),
                    }))
                })
                .collect()
        })
        .unwrap_or_default();
    json!(tools)
}

fn anthropic_messages(history: &[Value]) -> (String, Vec<Value>) {
    let mut system = Vec::new();
    let mut messages: Vec<Value> = Vec::new();

    fn push_block(messages: &mut Vec<Value>, role: &str, block: Value) {
        if let Some(last) = messages.last_mut()
            && last["role"] == role
            && let Some(content) = last.get_mut("content").and_then(Value::as_array_mut)
        {
            content.push(block);
            return;
        }
        messages.push(json!({"role": role, "content": [block]}));
    }

    for message in history {
        match message["role"].as_str().unwrap_or("") {
            "system" => {
                if let Some(text) = message["content"].as_str()
                    && !text.trim().is_empty()
                {
                    system.push(text.trim().to_string());
                }
            }
            "user" => {
                if let Some(text) = message["content"].as_str()
                    && !text.trim().is_empty()
                {
                    push_block(&mut messages, "user", json!({"type": "text", "text": text}));
                }
            }
            "assistant" => {
                if let Some(text) = message["content"].as_str()
                    && !text.trim().is_empty()
                {
                    push_block(
                        &mut messages,
                        "assistant",
                        json!({"type": "text", "text": text}),
                    );
                }
                if let Some(calls) = message["tool_calls"].as_array() {
                    for call in calls {
                        let id = call["id"].as_str().unwrap_or("tool");
                        let name = call["function"]["name"].as_str().unwrap_or("tool");
                        let input = call["function"]["arguments"]
                            .as_str()
                            .and_then(|args| serde_json::from_str::<Value>(args).ok())
                            .filter(Value::is_object)
                            .unwrap_or_else(|| json!({}));
                        push_block(
                            &mut messages,
                            "assistant",
                            json!({"type": "tool_use", "id": id, "name": name, "input": input}),
                        );
                    }
                }
            }
            "tool" => {
                let id = message["tool_call_id"].as_str().unwrap_or("tool");
                let content = message["content"]
                    .as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| message["content"].to_string());
                push_block(
                    &mut messages,
                    "user",
                    json!({"type": "tool_result", "tool_use_id": id, "content": content}),
                );
            }
            _ => {}
        }
    }

    (system.join("\n\n"), messages)
}

fn anthropic_request_body(
    cfg: Option<&Config>,
    model: &str,
    history: &[Value],
    max_tokens: u32,
    temperature: f64,
    mode: ToolMode,
) -> Value {
    let (system, messages) = anthropic_messages(history);
    let mut body = json!({
        "model": model,
        "messages": messages,
        "stream": true,
        "temperature": temperature.clamp(0.0, 1.0),
        "max_tokens": max_tokens,
    });
    if !system.is_empty() {
        body["system"] = json!(system);
    }
    if mode == ToolMode::Auto {
        body["tools"] = match cfg {
            Some(cfg) => anthropic_tools(cfg, mode),
            None => anthropic_tools_from(&tools::schema()),
        };
    }
    body
}

async fn stream_anthropic_once(
    client: &reqwest::Client,
    cfg: &Config,
    history: &[Value],
    say: &(dyn Fn(&str) + Send + Sync),
    on_delta: &(dyn Fn(&str) + Send + Sync),
    on_reasoning: &(dyn Fn(&str) + Send + Sync),
    interrupted: &AtomicBool,
    settings: StreamSettings,
) -> Result<StreamOutcome> {
    let round_started = Instant::now();
    let mut body = anthropic_request_body(
        Some(cfg),
        &cfg.model,
        history,
        cfg.max_tokens,
        cfg.temperature,
        settings.mode,
    );
    if settings.mode == ToolMode::Auto
        && let Some(tool) = &settings.forced_tool
    {
        body["tool_choice"] = json!({"type": "tool", "name": tool});
    }
    let url = cfg.anthropic_messages_url();
    let make_request = |body: &Value| {
        let mut request = client
            .post(&url)
            .header(reqwest::header::USER_AGENT, "jarvis-rs/0.1")
            .header("anthropic-version", "2023-06-01");
        if !cfg.api_key.trim().is_empty() {
            request = request.header("x-api-key", cfg.api_key.trim());
        }
        request.json(body)
    };
    let request_started = Instant::now();
    let mut response = match cancellable(interrupted, make_request(&body).send()).await {
        Some(response) => response?,
        None => bail!("interrupted"),
    };
    if !response.status().is_success()
        && settings.forced_tool.is_some()
        && matches!(response.status().as_u16(), 400 | 422)
    {
        if cfg.debug {
            eprintln!(
                "[{}] [llm] named tool_choice rejected ({}); retrying with auto",
                config::log_timestamp(),
                response.status()
            );
        }
        if let Some(map) = body.as_object_mut() {
            map.remove("tool_choice");
        }
        response = match cancellable(interrupted, make_request(&body).send()).await {
            Some(response) => response?,
            None => bail!("interrupted"),
        };
    }
    if !response.status().is_success() {
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        bail!("anthropic HTTP {status}: {text}");
    }

    let mut stream = response.bytes_stream();
    let mut pending: Vec<u8> = Vec::new();
    let mut content = String::new();
    let mut reasoning = String::new();
    let mut calls: BTreeMap<usize, Acc> = BTreeMap::new();
    let mut splitter = Splitter::new();
    let mut ttft_ms: Option<u64> = None;
    let first_sentence_ms: OnceLock<u64> = OnceLock::new();
    let gate = Mutex::new(SentenceGate::default());
    let say_timed = |sentence: &str| {
        let _ = first_sentence_ms.get_or_init(|| round_started.elapsed().as_millis() as u64);
        let mut gate = gate.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        gate.feed(
            sentence,
            settings.gate_claims,
            settings.allow_negative_claims,
            say,
        );
    };

    while let Some(chunk) = match cancellable(interrupted, stream.next()).await {
        Some(chunk) => chunk,
        None => bail!("interrupted"),
    } {
        if interrupted.load(Ordering::Relaxed) {
            bail!("interrupted");
        }
        pending.extend_from_slice(&chunk?);
        while let Some(position) = pending.iter().position(|&byte| byte == b'\n') {
            let raw: Vec<u8> = pending.drain(..=position).collect();
            let line = String::from_utf8_lossy(&raw);
            let Some(data) = line.trim().strip_prefix("data:") else {
                continue;
            };
            let data = data.trim();
            if data.is_empty() || data == "[DONE]" {
                continue;
            }
            let Ok(event) = serde_json::from_str::<Value>(data) else {
                continue;
            };
            match event["type"].as_str().unwrap_or("") {
                "content_block_start" => {
                    let index = event["index"].as_u64().unwrap_or(0) as usize;
                    let block = &event["content_block"];
                    if block["type"] == "tool_use" {
                        let acc = calls.entry(index).or_default();
                        acc.id = block["id"].as_str().unwrap_or("tool").to_string();
                        acc.name = block["name"].as_str().unwrap_or("tool").to_string();
                        if ttft_ms.is_none() {
                            ttft_ms = Some(request_started.elapsed().as_millis() as u64);
                        }
                    } else if block["type"] == "thinking" {
                        if let Some(thought) = block["thinking"].as_str()
                            && !thought.is_empty()
                        {
                            reasoning.push_str(thought);
                            on_reasoning(thought);
                        }
                    } else if let Some(text) = block["text"].as_str()
                        && !text.is_empty()
                    {
                        if ttft_ms.is_none() {
                            ttft_ms = Some(request_started.elapsed().as_millis() as u64);
                        }
                        on_delta(text);
                        content.push_str(text);
                        splitter.push(text, &say_timed);
                    }
                }
                "content_block_delta" => {
                    let index = event["index"].as_u64().unwrap_or(0) as usize;
                    let delta = &event["delta"];
                    match delta["type"].as_str().unwrap_or("") {
                        "thinking_delta" => {
                            if let Some(thought) = delta["thinking"].as_str()
                                && !thought.is_empty()
                            {
                                if reasoning.chars().count() < 12_000 {
                                    reasoning.push_str(thought);
                                }
                                on_reasoning(thought);
                            }
                        }
                        "text_delta" => {
                            if let Some(text) = delta["text"].as_str()
                                && !text.is_empty()
                            {
                                if ttft_ms.is_none() {
                                    ttft_ms = Some(request_started.elapsed().as_millis() as u64);
                                }
                                on_delta(text);
                                content.push_str(text);
                                splitter.push(text, &say_timed);
                            }
                        }
                        "input_json_delta" => {
                            let acc = calls.entry(index).or_default();
                            if let Some(fragment) = delta["partial_json"].as_str() {
                                acc.args.push_str(fragment);
                            }
                        }
                        _ => {}
                    }
                }
                "error" => {
                    let message = event["error"]["message"]
                        .as_str()
                        .unwrap_or("unknown Anthropic error");
                    bail!("anthropic stream: {message}");
                }
                _ => {}
            }
        }
    }

    if interrupted.load(Ordering::Relaxed) {
        bail!("interrupted");
    }
    splitter.flush(&say_timed);
    let held = gate
        .into_inner()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .finish();
    let total_ms = round_started.elapsed().as_millis() as u64;
    let round_metrics = LlmRoundMetrics {
        round: settings.round,
        ttft_ms: ttft_ms.unwrap_or(total_ms),
        first_sentence_ms: first_sentence_ms.get().copied(),
        total_ms,
    };
    if cfg.debug {
        eprintln!(
            "[{}] [llm] anthropic round {}: ttft_ms={}ms, total_ms={}ms, tool_calls={}",
            config::log_timestamp(),
            round_metrics.round,
            round_metrics.ttft_ms,
            round_metrics.total_ms,
            calls.len()
        );
    }
    Ok(StreamOutcome {
        content,
        reasoning,
        calls: calls
            .into_values()
            .map(|acc| Call {
                id: acc.id,
                name: acc.name,
                args: if acc.args.trim().is_empty() {
                    "{}".to_string()
                } else {
                    acc.args
                },
            })
            .collect(),
        metrics: round_metrics,
        held,
    })
}

fn request_body(
    model: &str,
    history: &[Value],
    max_tokens: u32,
    temperature: f64,
    reasoning_effort: Option<&str>,
) -> Value {
    let mut body = json!({
        "model": model,
        "messages": history,
        "stream": true,
        "temperature": temperature,
        "max_tokens": max_tokens,
    });
    if let Some(effort) = reasoning_effort {
        body["reasoning_effort"] = json!(effort);
    }
    body
}

fn vision_body(
    model: &str,
    prompt: &str,
    image_url: &str,
    max_tokens: u32,
    temperature: f64,
    reasoning_effort: Option<&str>,
) -> Value {
    let mut body = json!({
        "model": model,
        "messages": [{
            "role": "user",
            "content": [
                {"type": "text", "text": prompt},
                {"type": "image_url", "image_url": {
                    "url": image_url
                }}
            ]
        }],
        "temperature": temperature,
        "max_tokens": max_tokens,
    });
    if let Some(effort) = reasoning_effort {
        body["reasoning_effort"] = json!(effort);
    }
    body
}

/// Send one raw base64 JPEG to the optional vision endpoint.
pub async fn analyze_image(
    client: &reqwest::Client,
    cfg: &Config,
    image_base64: &str,
    prompt: &str,
    max_tokens: u32,
) -> Result<String> {
    let url = format!("data:image/jpeg;base64,{image_base64}");
    analyze_image_url(client, cfg, &url, prompt, max_tokens).await
}

/// Send an image data URL (JPEG/PNG/WebP) to the optional vision endpoint.
pub async fn analyze_image_url(
    client: &reqwest::Client,
    cfg: &Config,
    image_url: &str,
    prompt: &str,
    max_tokens: u32,
) -> Result<String> {
    let body = vision_body(
        &cfg.vision_model,
        prompt,
        image_url,
        max_tokens,
        cfg.temperature,
        cfg.reasoning_effort.as_deref(),
    );
    let url = cfg.vision_chat_url();
    let mut request = client
        .post(&url)
        .header(reqwest::header::USER_AGENT, "jarvis-rs/0.1");
    if let Some(authorization) = api_key_header(&cfg.vision_api_key) {
        request = request.header(reqwest::header::AUTHORIZATION, authorization);
    }
    if wants_opencode_session(&url) {
        request = request.header("x-opencode-session", "jarvis-voice");
    }
    let response = request.json(&body).send().await?;
    if !response.status().is_success() {
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        bail!("vision HTTP {status}: {text}");
    }
    let value: Value = response.json().await?;
    value["choices"][0]["message"]["content"]
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
        .ok_or_else(|| anyhow::anyhow!("vision: пустой ответ модели"))
}

/// Minimal non-streaming probe used by the Settings "Проверить" button.
/// The raw API key is placed only into the request header; errors and the
/// returned message never include it.
pub async fn test_connection(
    provider: LlmProvider,
    base_url: &str,
    model: &str,
    api_key: &str,
) -> Result<String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()?;
    let history = vec![json!({"role": "user", "content": "ping"})];
    let (url, body) = if provider == LlmProvider::Anthropic {
        let mut body = anthropic_request_body(None, model, &history, 8, 0.0, ToolMode::None);
        body["stream"] = json!(false);
        (config::anthropic_messages_url(base_url), body)
    } else {
        let mut body = request_body(model, &history, 8, 0.0, None);
        body["stream"] = json!(false);
        (config::llm_chat_url(provider, base_url), body)
    };
    let mut request = client
        .post(&url)
        .header(reqwest::header::USER_AGENT, "jarvis-rs/0.1");
    if provider == LlmProvider::Anthropic {
        request = request
            .header("x-api-key", api_key.trim())
            .header("anthropic-version", "2023-06-01");
    } else if !api_key.trim().is_empty() {
        request = request.header(
            reqwest::header::AUTHORIZATION,
            format!("Bearer {}", api_key.trim()),
        );
    }
    let response = request.json(&body).send().await?;
    let status = response.status();
    if !status.is_success() {
        let text = response.text().await.unwrap_or_default();
        let preview: String = text.chars().take(300).collect();
        bail!("HTTP {status}: {preview}");
    }
    Ok(format!(
        "Подключение работает: {} / {}",
        provider.as_str(),
        model
    ))
}

fn api_key_header(api_key: &str) -> Option<String> {
    let api_key = api_key.trim();
    if api_key.is_empty() {
        None
    } else {
        Some(format!("Bearer {api_key}"))
    }
}

fn wants_opencode_session(url: &str) -> bool {
    url.to_ascii_lowercase().contains("opencode")
}

async fn stream_once(
    client: &reqwest::Client,
    cfg: &Config,
    history: &[Value],
    say: &(dyn Fn(&str) + Send + Sync),
    on_delta: &(dyn Fn(&str) + Send + Sync),
    on_reasoning: &(dyn Fn(&str) + Send + Sync),
    interrupted: &AtomicBool,
    settings: StreamSettings,
) -> Result<StreamOutcome> {
    if cfg.llm_provider == LlmProvider::Anthropic {
        return stream_anthropic_once(
            client,
            cfg,
            history,
            say,
            on_delta,
            on_reasoning,
            interrupted,
            settings,
        )
        .await;
    }
    let round_started = Instant::now();
    let reasoning_effort = match cfg.llm_provider {
        LlmProvider::Opencode | LlmProvider::Deepseek => cfg.reasoning_effort.as_deref(),
        _ => None,
    };
    let mut body = request_body(
        &cfg.model,
        history,
        cfg.max_tokens,
        cfg.temperature,
        reasoning_effort,
    );

    match settings.mode {
        ToolMode::Auto => {
            body["tools"] = tools::schema_for(cfg);
            if let Some(tool) = &settings.forced_tool {
                body["tool_choice"] = json!({"type": "function", "function": {"name": tool}});
            } else {
                body["tool_choice"] = json!("auto");
            }
        }
        ToolMode::None => {
            // Keep the tools declared but forbid calls: some models return an
            // empty message if the history has tool_calls but no tools at all.
            body["tools"] = tools::schema_for(cfg);
            body["tool_choice"] = json!("none");
        }
    }

    let url = cfg.chat_url();
    let make_request = |body: &Value| {
        let mut request = client
            .post(&url)
            .header(reqwest::header::USER_AGENT, "jarvis-rs/0.1");
        if let Some(authorization) = api_key_header(&cfg.api_key) {
            request = request.header(reqwest::header::AUTHORIZATION, authorization);
        }
        if wants_opencode_session(&url) {
            request = request.header("x-opencode-session", "jarvis-voice");
        }
        request.json(body)
    };
    let request_started = Instant::now();
    let mut response = match cancellable(interrupted, make_request(&body).send()).await {
        Some(response) => response?,
        None => bail!("interrupted"),
    };
    if !response.status().is_success()
        && settings.forced_tool.is_some()
        && matches!(response.status().as_u16(), 400 | 422)
    {
        if cfg.debug {
            eprintln!(
                "[{}] [llm] named tool_choice rejected ({}); retrying with auto",
                config::log_timestamp(),
                response.status()
            );
        }
        body["tool_choice"] = json!("auto");
        response = match cancellable(interrupted, make_request(&body).send()).await {
            Some(response) => response?,
            None => bail!("interrupted"),
        };
    }

    if !response.status().is_success() {
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        bail!("llm HTTP {status}: {text}");
    }

    let mut stream = response.bytes_stream();
    let mut pending: Vec<u8> = Vec::new();
    let mut content = String::new();
    let mut reasoning = String::new();
    let mut calls: BTreeMap<usize, Acc> = BTreeMap::new();
    let mut splitter = Splitter::new();
    let mut ttft_ms: Option<u64> = None;
    let first_sentence_ms: OnceLock<u64> = OnceLock::new();
    let gate = Mutex::new(SentenceGate::default());
    let say_timed = |sentence: &str| {
        let _ = first_sentence_ms.get_or_init(|| round_started.elapsed().as_millis() as u64);
        let mut gate = gate.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        gate.feed(
            sentence,
            settings.gate_claims,
            settings.allow_negative_claims,
            say,
        );
    };

    while let Some(chunk) = match cancellable(interrupted, stream.next()).await {
        Some(chunk) => chunk,
        None => bail!("interrupted"),
    } {
        if interrupted.load(Ordering::Relaxed) {
            bail!("interrupted");
        }
        let chunk = chunk?;
        pending.extend_from_slice(&chunk);

        while let Some(pos) = pending.iter().position(|&b| b == b'\n') {
            let raw: Vec<u8> = pending.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&raw);
            let line = line.trim();

            let Some(data) = line.strip_prefix("data:") else {
                continue;
            };
            let data = data.trim();
            if data.is_empty() || data == "[DONE]" {
                continue;
            }

            let Ok(obj) = serde_json::from_str::<Value>(data) else {
                continue;
            };
            let Some(choices) = obj.get("choices").and_then(Value::as_array) else {
                continue;
            };
            let Some(delta) = choices.first().and_then(|c| c.get("delta")) else {
                continue;
            };

            if let Some(thought) = reasoning_delta(delta) {
                if reasoning.chars().count() < 12_000 {
                    reasoning.push_str(thought);
                }
                on_reasoning(thought);
            }

            if let Some(text) = delta.get("content").and_then(Value::as_str) {
                if !text.is_empty() && ttft_ms.is_none() {
                    ttft_ms = Some(request_started.elapsed().as_millis() as u64);
                }
                if !text.is_empty() {
                    on_delta(text);
                }
                content.push_str(text);
                splitter.push(text, &say_timed);
            }

            if let Some(tcs) = delta.get("tool_calls").and_then(Value::as_array) {
                if !tcs.is_empty() && ttft_ms.is_none() {
                    ttft_ms = Some(request_started.elapsed().as_millis() as u64);
                }
                for tc in tcs {
                    let index = tc.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                    let acc = calls.entry(index).or_default();
                    if let Some(id) = tc.get("id").and_then(Value::as_str) {
                        acc.id = id.to_string();
                    }
                    if let Some(name) = tc
                        .get("function")
                        .and_then(|f| f.get("name"))
                        .and_then(Value::as_str)
                    {
                        acc.name.push_str(name);
                    }
                    if let Some(args) = tc
                        .get("function")
                        .and_then(|f| f.get("arguments"))
                        .and_then(Value::as_str)
                    {
                        acc.args.push_str(args);
                    }
                }
            }
        }
    }

    if interrupted.load(Ordering::Relaxed) {
        bail!("interrupted");
    }

    let mut calls: Vec<Call> = calls
        .into_values()
        .map(|acc| Call {
            id: acc.id,
            name: acc.name,
            args: acc.args,
        })
        .collect();

    if calls.is_empty() && contains_dsml(&content) {
        let parsed = parse_dsml_calls(&content);
        if !parsed.is_empty() {
            content = strip_dsml(&content);
            calls = parsed;
        }
    }

    splitter.flush(&say_timed);
    let held = gate
        .into_inner()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .finish();

    let total_ms = round_started.elapsed().as_millis() as u64;
    let round_metrics = LlmRoundMetrics {
        round: settings.round,
        ttft_ms: ttft_ms.unwrap_or(total_ms),
        first_sentence_ms: first_sentence_ms.get().copied(),
        total_ms,
    };

    if cfg.debug {
        eprintln!(
            "[{}] [llm] round {}: ttft_ms={}ms, first_sentence_ms={}, total_ms={}ms, tool_calls={}",
            config::log_timestamp(),
            round_metrics.round,
            round_metrics.ttft_ms,
            round_metrics
                .first_sentence_ms
                .map(|ms| format!("{ms}ms"))
                .unwrap_or_else(|| "-".to_string()),
            round_metrics.total_ms,
            calls.len()
        );
    }

    Ok(StreamOutcome {
        content,
        reasoning,
        calls,
        metrics: round_metrics,
        held,
    })
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let cut: String = text.chars().take(max).collect();
    format!("{cut}…")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{
        MAX_TOOL_ROUNDS, SentenceGate, Splitter, ToolMode, anthropic_messages,
        anthropic_request_body, api_key_header, compact_history, is_parallel_safe_tool,
        looks_like_action_request, looks_like_unbacked_action_claim, parse_dsml_calls,
        request_body, requested_tool_name, round_mode, strip_dsml, vision_body,
        wants_opencode_session,
    };

    #[test]
    fn anthropic_body_moves_system_and_converts_tool_history() {
        let history = vec![
            json!({"role": "system", "content": "Ты JARVIS."}),
            json!({"role": "user", "content": "Открой Spotify"}),
            json!({
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": "call_1",
                    "type": "function",
                    "function": {"name": "open_app", "arguments": "{\"name\":\"Spotify\"}"}
                }]
            }),
            json!({"role": "tool", "tool_call_id": "call_1", "content": "Готово"}),
            json!({"role": "assistant", "content": "Открываю."}),
        ];
        let body = anthropic_request_body(None, "claude-test", &history, 256, 0.2, ToolMode::None);
        assert_eq!(body["model"], "claude-test");
        assert_eq!(body["system"], "Ты JARVIS.");
        assert_eq!(body["max_tokens"], 256);
        assert!(body.get("tools").is_none());
        let messages = body["messages"].as_array().unwrap();
        assert_eq!(messages[0]["role"], "user");
        assert_eq!(messages[1]["role"], "assistant");
        assert_eq!(messages[1]["content"][0]["type"], "tool_use");
        assert_eq!(messages[1]["content"][0]["input"]["name"], "Spotify");
        assert_eq!(messages[2]["role"], "user");
        assert_eq!(messages[2]["content"][0]["type"], "tool_result");
        assert_eq!(messages[2]["content"][0]["tool_use_id"], "call_1");
        assert_eq!(messages[3]["role"], "assistant");
    }

    #[test]
    fn anthropic_null_tool_arguments_become_an_empty_object() {
        let history = vec![
            json!({"role": "user", "content": "test"}),
            json!({
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": "call_null",
                    "type": "function",
                    "function": {"name": "get_time", "arguments": "null"}
                }]
            }),
        ];
        let (_, messages) = anthropic_messages(&history);
        let tool_use = &messages[1]["content"][0];
        assert_eq!(tool_use["type"], "tool_use");
        assert!(tool_use["input"].is_object());
        assert_eq!(tool_use["input"], json!({}));

        let history = vec![
            json!({"role": "user", "content": "test"}),
            json!({
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": "call_string",
                    "type": "function",
                    "function": {"name": "get_time", "arguments": "\"nope\""}
                }]
            }),
        ];
        let (_, messages) = anthropic_messages(&history);
        assert_eq!(messages[1]["content"][0]["input"], json!({}));
    }

    #[test]
    fn anthropic_tool_mode_declares_openai_schema_as_input_schema() {
        let body = anthropic_request_body(
            None,
            "claude-test",
            &[json!({"role": "user", "content": "hi"})],
            64,
            0.0,
            ToolMode::Auto,
        );
        let tools = body["tools"].as_array().expect("tools");
        assert!(!tools.is_empty());
        assert!(tools.iter().all(|tool| tool.get("input_schema").is_some()));
        assert!(tools.iter().all(|tool| tool.get("function").is_none()));
    }

    #[test]
    fn anthropic_messages_merge_consecutive_roles() {
        let (system, messages) = anthropic_messages(&[
            json!({"role": "system", "content": "A"}),
            json!({"role": "system", "content": "B"}),
            json!({"role": "user", "content": "one"}),
            json!({"role": "user", "content": "two"}),
        ]);
        assert_eq!(system, "A\n\nB");
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0]["content"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn openai_request_body_is_streaming_and_provider_agnostic() {
        let history = vec![json!({"role": "user", "content": "hello"})];
        let body = request_body("gpt-test", &history, 128, 0.4, Some("none"));
        assert_eq!(body["model"], "gpt-test");
        assert_eq!(body["stream"], true);
        assert_eq!(body["max_tokens"], 128);
        assert_eq!(body["reasoning_effort"], "none");
        assert_eq!(body["messages"][0]["content"], "hello");
    }

    #[test]
    fn splitter_does_not_pause_on_a_comma() {
        let mut splitter = Splitter::new();
        let parts = std::cell::RefCell::new(Vec::new());
        let text = "Сегодня в Москве ожидается переменная облачность, а к вечеру возможен дождь.";
        splitter.push(text, &|part| parts.borrow_mut().push(part.to_string()));
        splitter.flush(&|part| parts.borrow_mut().push(part.to_string()));

        let parts = parts.into_inner();
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0], text);
    }

    #[test]
    fn splitter_splits_long_clauses_at_punctuation() {
        let mut splitter = Splitter::new();
        let parts = std::cell::RefCell::new(Vec::new());
        let text = "Это довольно длинная фраза, которая должна разбиться на части, чтобы синтез речи начался раньше, и голос не ждал конца всего предложения.";
        for chunk in text.chars() {
            splitter.push(&chunk.to_string(), &|part| {
                parts.borrow_mut().push(part.to_string())
            });
        }
        splitter.flush(&|part| parts.borrow_mut().push(part.to_string()));
        let parts = parts.into_inner();
        assert!(parts.len() >= 2, "long clause should split, got {parts:?}");
    }

    #[test]
    fn splitter_never_speaks_partial_dsml_tags() {
        let mut splitter = Splitter::new();
        let parts = std::cell::RefCell::new(Vec::new());
        let say = |part: &str| parts.borrow_mut().push(part.to_string());

        splitter.push("Сейчас полдень.", &say);
        splitter.push(
            " <|DSML| calls>\n<|DSML| invoke name=\"get_time\"></|DSML| invoke>",
            &say,
        );
        splitter.flush(&say);

        let parts = parts.into_inner();
        assert_eq!(parts, ["Сейчас полдень."]);
        assert!(parts.iter().all(|part| !part.contains("DSML")));
    }

    #[test]
    fn detects_unbacked_action_claims() {
        for claim in [
            "Открыл YouTube.",
            "Закрыл.",
            "Свернул окно.",
            "Развернул.",
            "Перенёс окно на второй монитор.",
            "Перевёл на другой экран.",
            "Поставил на паузу.",
            "Включил музыку.",
            "Врубил.",
            "Перемотал.",
            "Записал в буфер.",
            "Громкость на 20.",
            "Поменял местами.",
            "Сейчас проверю.",
            "Секунду, проверю.",
            "Проверяю погоду.",
            "Я уже открыл Spotify.",
            "Конечно, открываю YouTube.",
            "Сейчас открою YouTube.",
            "Ставлю на паузу.",
            "Вызвал — инструмент отказал: путь вне разрешенных директорий.",
            "Вызвал инструмент mcp__filesystem__read_text_file.",
            "Такого файла нет — в Documents его не нашлось.",
            "Ответ: файл не найден — ENOENT, такого пути в Documents нет.",
            "Поиск по этой абракадабре ничего не дал — трека нет.",
            "Не выйдет — этот файл вне разрешенной директории, доступ только к Documents.",
            "Инструмент вернул ошибку доступа.",
            "Запускаю его.",
            "Запускаю EA Updater.",
            "Такого приложения нет — open_app его не нашёл.",
            "MCP filesystem отказал: файл не прочитан.",
            "Вызвал — он не открыл ничего, а выдал список на выбор.",
        ] {
            assert!(
                looks_like_unbacked_action_claim(claim),
                "claim not detected: {claim}"
            );
        }
    }

    #[test]
    fn explicit_tool_requests_map_to_forced_tool_names() {
        let available = vec![
            "open_app".to_string(),
            "run_command".to_string(),
            "mcp__filesystem__read_text_file".to_string(),
            "mcp__filesystem__list_allowed_directories".to_string(),
            "mcp__spotify__search".to_string(),
            "mcp__spotify__status".to_string(),
            "mcp__spotify__play".to_string(),
        ];
        assert_eq!(
            requested_tool_name(
                "Вызови инструмент mcp__filesystem__read_text_file с path=\"x\"",
                &available
            )
            .as_deref(),
            Some("mcp__filesystem__read_text_file")
        );
        assert_eq!(
            requested_tool_name(
                "Прочитай через MCP filesystem файл C:\\Windows\\hosts",
                &available
            )
            .as_deref(),
            Some("mcp__filesystem__read_text_file")
        );
        assert_eq!(
            requested_tool_name("Найди через MCP Spotify трек X", &available).as_deref(),
            Some("mcp__spotify__search")
        );
        assert_eq!(
            requested_tool_name("Проверь статус Spotify через MCP", &available).as_deref(),
            Some("mcp__spotify__status")
        );
        assert_eq!(requested_tool_name("Открой блокнот", &available), None);
        assert_eq!(
            requested_tool_name("Не используй run_command для этого", &available),
            None
        );
        assert_eq!(
            requested_tool_name("Не используй MCP, прочитай файл вручную", &available),
            None
        );
        assert_eq!(
            requested_tool_name("Открой приложение ZyzzyxQwerty 987654", &available).as_deref(),
            Some("open_app")
        );
    }

    #[test]
    fn does_not_flag_normal_answers_as_action_claims() {
        for text in [
            "Сегодня в Москве переменная облачность, к вечеру дождь.",
            "Однажды я открыл дверь и увидел старый сад.",
            "Ответ — сорок два.",
            "Чтобы открыть файл, нажми Control и O.",
        ] {
            assert!(
                !looks_like_unbacked_action_claim(text),
                "false positive: {text}"
            );
        }
    }

    #[test]
    fn action_request_guard_keeps_stories_fast() {
        assert!(looks_like_action_request("открой ютуб"));
        assert!(looks_like_action_request("сделай громкость 20 в спотифай"));
        assert!(looks_like_action_request("закрой это окно"));
        assert!(!looks_like_action_request("расскажи длинную историю"));
        assert!(!looks_like_action_request("как дела?"));
    }

    #[test]
    fn corrective_retry_spells_out_zero_tool_calls() {
        let text = super::corrective_instruction(&["Открыл YouTube.".to_string()]);
        assert!(text.contains("tool_calls = 0"));
        assert!(text.contains("open_url"));
        assert!(text.contains("Открыл YouTube."));
    }

    #[test]
    fn sentence_gate_holds_claims_but_streams_normal_answers() {
        let said = std::cell::RefCell::new(Vec::new());
        let say = |part: &str| said.borrow_mut().push(part.to_string());
        let mut normal = SentenceGate::default();
        normal.feed("Сегодня ясно.", true, false, &say);
        assert_eq!(said.into_inner(), ["Сегодня ясно."]);

        let said = std::cell::RefCell::new(Vec::new());
        let say = |part: &str| said.borrow_mut().push(part.to_string());
        let mut claim = SentenceGate::default();
        claim.feed("Открыл YouTube.", true, false, &say);
        claim.feed("Что-нибудь ещё?", true, false, &say);
        assert!(said.borrow().is_empty());
        assert_eq!(
            claim.finish().unwrap(),
            ["Открыл YouTube.", "Что-нибудь ещё?"]
        );

        let said = std::cell::RefCell::new(Vec::new());
        let say = |part: &str| said.borrow_mut().push(part.to_string());
        let mut ungated = SentenceGate::default();
        ungated.feed("Открыл YouTube.", false, false, &say);
        assert_eq!(said.into_inner(), ["Открыл YouTube."]);

        let said = std::cell::RefCell::new(Vec::new());
        let say = |part: &str| said.borrow_mut().push(part.to_string());
        let mut late = SentenceGate::default();
        late.feed("Вот результат.", true, false, &say);
        late.feed("Вызвал инструмент, файл не найден.", true, false, &say);
        assert_eq!(said.into_inner(), ["Вот результат."]);
        assert_eq!(
            late.finish().unwrap(),
            ["Вызвал инструмент, файл не найден."]
        );

        let said = std::cell::RefCell::new(Vec::new());
        let say = |part: &str| said.borrow_mut().push(part.to_string());
        let mut backed_failure = SentenceGate::default();
        backed_failure.feed("Не нашёл приложение с таким именем.", true, true, &say);
        assert_eq!(said.into_inner(), ["Не нашёл приложение с таким именем."]);
        assert!(backed_failure.finish().is_none());
    }

    #[test]
    fn mixed_tool_failure_gate_accepts_honest_negative_report() {
        let said = std::cell::RefCell::new(Vec::new());
        let say = |part: &str| said.borrow_mut().push(part.to_string());
        let mut honest = SentenceGate::default();
        honest.feed("Открыл две ссылки, третья не найдена.", true, true, &say);
        assert_eq!(said.into_inner(), ["Открыл две ссылки, третья не найдена."]);
        assert!(honest.finish().is_none());

        let said = std::cell::RefCell::new(Vec::new());
        let say = |part: &str| said.borrow_mut().push(part.to_string());
        let mut false_claim = SentenceGate::default();
        false_claim.feed("Открыл все три ссылки.", true, true, &say);
        assert!(said.borrow().is_empty());
        assert_eq!(false_claim.finish().unwrap(), ["Открыл все три ссылки."]);
    }

    #[test]
    fn parallel_safe_tools_are_limited_to_independent_operations() {
        for name in [
            "open_url",
            "fetch_page",
            "get_weather",
            "get_time",
            "system_info",
            "read_file",
            "list_dir",
        ] {
            assert!(
                is_parallel_safe_tool(name),
                "{name} should be parallel-safe"
            );
        }
        for name in [
            "web_search",
            "open_app",
            "run_command",
            "write_file",
            "play_music",
            "window_control",
            "mcp__filesystem__read_text_file",
        ] {
            assert!(
                !is_parallel_safe_tool(name),
                "{name} should stay sequential"
            );
        }
    }

    #[test]
    fn tool_mode_stays_auto_until_final_safety_round() {
        for round in 0..MAX_TOOL_ROUNDS - 1 {
            assert_eq!(round_mode(round), ToolMode::Auto, "round {round}");
        }
        assert_eq!(round_mode(MAX_TOOL_ROUNDS - 1), ToolMode::None);
    }

    #[test]
    fn request_body_omits_empty_reasoning_effort() {
        let history = vec![json!({"role": "user", "content": "hi"})];

        let without = request_body("test-model", &history, 800, 0.7, None);
        assert!(without.get("reasoning_effort").is_none());
        assert_eq!(without["max_tokens"], 800);
        assert_eq!(without["temperature"], 0.7);
        assert_eq!(without["stream"], true);

        let with = request_body("test-model", &history, 800, 0.7, Some("none"));
        assert_eq!(with["reasoning_effort"], "none");
    }

    #[test]
    fn vision_payload_formats_image_url_and_optional_effort() {
        let without = vision_body(
            "vision-model",
            "Опиши экран",
            "data:image/jpeg;base64,abc123",
            800,
            0.7,
            None,
        );
        assert_eq!(without["model"], "vision-model");
        assert_eq!(without["messages"][0]["content"][0]["text"], "Опиши экран");
        assert_eq!(
            without["messages"][0]["content"][1]["image_url"]["url"],
            "data:image/jpeg;base64,abc123"
        );
        assert!(without.get("reasoning_effort").is_none());

        let with = vision_body(
            "vision-model",
            "Опиши",
            "data:image/png;base64,abc",
            800,
            0.7,
            Some("none"),
        );
        assert_eq!(with["reasoning_effort"], "none");
    }

    #[test]
    fn auth_and_session_headers_are_provider_aware() {
        assert_eq!(api_key_header("   "), None);
        assert_eq!(api_key_header(" sk-test "), Some("Bearer sk-test".into()));
        assert!(wants_opencode_session(
            "https://opencode.ai/inference/go/openai/v1/chat/completions"
        ));
        assert!(!wants_opencode_session(
            "http://localhost:11434/v1/chat/completions"
        ));
        assert!(!wants_opencode_session(
            "https://openrouter.ai/api/v1/chat/completions"
        ));
    }

    #[test]
    fn compact_history_keeps_tool_summary_without_orphans() {
        let mut history = vec![
            json!({"role": "system", "content": "sys"}),
            json!({"role": "user", "content": "Который час и погода?"}),
            json!({
                "role": "assistant",
                "content": null,
                "tool_calls": [{"id": "call_1", "type": "function",
                                "function": {"name": "get_time", "arguments": "{}"}}]
            }),
            json!({"role": "tool", "tool_call_id": "call_1", "content": "12:00"}),
            json!({
                "role": "assistant",
                "content": null,
                "tool_calls": [{"id": "call_2", "type": "function",
                                "function": {"name": "get_weather", "arguments": "{}"}}]
            }),
            json!({"role": "tool", "tool_call_id": "call_2", "content": "Москва, +5"}),
            json!({"role": "assistant", "content": "Сейчас двенадцать, в Москве плюс пять."}),
            json!({"role": "user", "content": "А завтра?"}),
        ];

        compact_history(
            &mut history,
            &[
                "get_time -> 12:00".to_string(),
                "get_weather -> Москва, +5".to_string(),
            ],
        );

        assert!(history.iter().all(|msg| msg["role"] != "tool"));
        assert!(history.iter().all(|msg| msg.get("tool_calls").is_none()));
        assert_eq!(
            history.iter().filter(|msg| msg["role"] == "system").count(),
            1
        );
        let note = history[0]["content"]
            .as_str()
            .expect("initial system message");
        assert!(note.starts_with("sys"));
        assert!(note.contains("[Tools]"));
        assert!(note.contains("get_time -> 12:00"));
        assert!(note.contains("get_weather -> Москва, +5"));
        assert!(
            history
                .iter()
                .filter(|msg| msg["role"] == "assistant")
                .all(|msg| {
                    msg["content"].as_str().is_none_or(|text| {
                        !text.contains("[Tools]") && !text.contains("get_time ->")
                    })
                })
        );
        assert_eq!(history.last().unwrap()["content"], "А завтра?");
    }

    #[test]
    fn compact_history_merges_recent_tool_notes() {
        let mut history = vec![
            json!({"role": "system", "content": "sys"}),
            json!({"role": "system", "content": "[Tools]\n- old_tool -> old result"}),
            json!({"role": "user", "content": "question"}),
            json!({"role": "assistant", "content": "answer"}),
        ];

        compact_history(&mut history, &["new_tool -> new result".to_string()]);

        assert_eq!(
            history.iter().filter(|msg| msg["role"] == "system").count(),
            1
        );
        let note = history[0]["content"].as_str().unwrap();
        assert!(note.contains("old_tool -> old result"));
        assert!(note.contains("new_tool -> new result"));
    }

    #[test]
    fn tool_context_survives_system_prompt_rebuild() {
        let previous = json!({
            "role": "system",
            "content": "base\n\n[Tools]\n- play_music -> Example Artist — Example Track"
        });
        let rebuilt = super::carry_tool_context(
            Some(&previous),
            json!({"role": "system", "content": "fresh base"}),
        );
        let content = rebuilt["content"].as_str().unwrap();
        assert!(content.starts_with("fresh base"));
        assert!(content.contains("[Tools]"));
        assert!(content.contains("play_music -> Example Artist"));
    }

    #[test]
    fn parses_dsml_tool_calls() {
        let text = r#"<|DSML| calls>
<|DSML| invoke name="play_music">
<|DSML| parameter name="query" string="true">Test Artist Test Song</|DSML| parameter>
<|DSML| parameter name="album" string="false">true</|DSML| parameter>
</|DSML| invoke>
</|DSML| calls>"#;

        let calls = parse_dsml_calls(text);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "play_music");
        assert!(calls[0].args.contains("Test Artist"));
        assert!(calls[0].args.contains("true"));
        assert_eq!(strip_dsml(text), "");
    }

    #[test]
    fn parses_fullwidth_dsml_tool_calls() {
        let bar = '\u{ff5c}';
        let open = format!("<{bar}DSML{bar}");
        let close = format!("</{bar}DSML{bar}");
        let text = format!(
            "{open} calls>\n{open} invoke name=\"play_playlist\">\n\
             {open} parameter name=\"playlist\" string=\"true\">Local Mix{close} parameter>\n\
             {close} invoke>\n{close} calls>"
        );
        let calls = parse_dsml_calls(&text);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "play_playlist");
        assert!(calls[0].args.contains("Local Mix"));
        assert_eq!(strip_dsml(&text), "");
    }

    #[test]
    fn call_starts_media_detection() {
        assert!(super::call_starts_media("play_music", "{}"));
        assert!(super::call_starts_media("play_playlist", "{}"));
        assert!(super::call_starts_media("play_playlist_track", "{}"));
        assert!(super::call_starts_media("play_set", "{}"));
        assert!(!super::call_starts_media(
            "play_set",
            r#"{"queue_only":true}"#
        ));
        assert!(super::call_starts_media(
            "spotify_control",
            r#"{"command":"resume"}"#
        ));
        assert!(!super::call_starts_media(
            "spotify_control",
            r#"{"command":"pause"}"#
        ));
        assert!(super::call_starts_media(
            "media_control",
            r#"{"action":"play"}"#
        ));
        assert!(!super::call_starts_media(
            "media_control",
            r#"{"action":"pause"}"#
        ));
        assert!(super::call_starts_media("mcp__spotify__play", "{}"));
        assert!(super::call_starts_media("mcp__spotify__playlist", "{}"));
        assert!(super::call_starts_media(
            "mcp__spotify__control",
            r#"{"command":"resume"}"#
        ));
    }

    #[test]
    fn fresh_fact_questions_force_a_search_but_local_actions_do_not() {
        assert!(super::looks_like_fresh_fact_question(
            "Какие сейчас актуальные сборки Widget?"
        ));
        assert!(super::looks_like_fresh_fact_question(
            "Latest version of ripgrep?"
        ));
        assert!(!super::looks_like_fresh_fact_question("Включи музыку"));
        assert!(!super::looks_like_fresh_fact_question("Открой проводник"));
        assert!(!super::looks_like_fresh_fact_question(
            "Какая погода завтра?"
        ));
        assert!(!super::looks_like_fresh_fact_question("Как дела?"));
        assert!(super::looks_like_fresh_fact_question(
            "Я же тебе говорю про ПроектАльфа и ПроектБета"
        ));
        assert!(!super::looks_like_playback_command(
            "Включи ролик на YouTube"
        ));
        assert!(super::looks_like_playback_command(
            "Включи песню Sample Track"
        ));
    }

    #[test]
    fn mcp_spotify_play_counts_as_media_and_parallel_control_is_safe() {
        assert!(super::call_starts_media("mcp__spotify__play", "{}"));
        assert!(is_parallel_safe_tool("spotify_control"));
        assert!(is_parallel_safe_tool("mcp__spotify__control"));
        assert!(is_parallel_safe_tool("media_control"));
    }

    #[tokio::test]
    async fn interrupt_cancels_pending_http_or_tool_await() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::Duration;

        // Same wrapper used around `.send()`, SSE chunk waits and tool calls:
        // a pending future must be dropped as soon as the turn is interrupted.
        let interrupted = Arc::new(AtomicBool::new(false));
        let flag = interrupted.clone();
        let setter = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(30)).await;
            flag.store(true, Ordering::SeqCst);
        });

        let result = tokio::time::timeout(
            Duration::from_secs(1),
            super::cancellable(&interrupted, std::future::pending::<()>()),
        )
        .await;
        setter.await.unwrap();
        assert!(matches!(result, Ok(None)));
    }

    #[test]
    fn playback_commands_block_browser_tools() {
        assert!(super::looks_like_playback_command("Включи Sample Track"));
        assert!(super::looks_like_playback_command(
            "А теперь включи обратно Sample Track этих"
        ));
        assert!(super::looks_like_playback_command("Поставь Sample Artist"));
        assert!(!super::looks_like_playback_command(
            "Включи новости за сегодня"
        ));
        assert!(!super::looks_like_playback_command(
            "Расскажи про Sample Track"
        ));
        assert!(!super::looks_like_playback_command("Какая погода?"));
    }

    #[test]
    fn reasoning_delta_reads_common_provider_fields() {
        assert_eq!(
            super::reasoning_delta(&json!({"reasoning_content": "step one"})),
            Some("step one")
        );
        assert_eq!(
            super::reasoning_delta(&json!({"reasoning": "step two"})),
            Some("step two")
        );
        assert_eq!(
            super::reasoning_delta(&json!({"thinking": "step three"})),
            Some("step three")
        );
        assert_eq!(super::reasoning_delta(&json!({"content": "answer"})), None);
    }

    #[test]
    fn music_tool_args_receive_original_user_phrase() {
        assert!(super::is_music_play_tool("play_music"));
        assert!(super::is_music_play_tool("play_set"));
        assert!(super::is_music_play_tool("mcp__spotify__play"));
        assert!(super::is_music_play_tool("spotify_queue"));
        assert!(!super::is_music_play_tool("web_search"));

        let args = super::with_user_query_arg(
            r#"{"query":"Sample Track"}"#,
            "Включи Sample Track — это Demo Artist",
        );
        let value: serde_json::Value = serde_json::from_str(&args).unwrap();
        assert_eq!(value["query"], "Sample Track");
        assert_eq!(value["user_query"], "Включи Sample Track — это Demo Artist");

        let existing = super::with_user_query_arg(
            r#"{"query":"Sample Track","user_query":"already set"}"#,
            "new phrase",
        );
        let value: serde_json::Value = serde_json::from_str(&existing).unwrap();
        assert_eq!(value["user_query"], "already set");
    }
}
