use std::collections::BTreeMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use futures_util::StreamExt;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    config::{self, Config},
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
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ToolMode {
    Auto,
    None,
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
    pub on_tool_started: &'a (dyn Fn(&str) + Send + Sync),
    pub on_tool_finished: &'a (dyn Fn(&str, &str) + Send + Sync),
}

fn noop_sentence(_: &str) {}
fn noop_tool_started(_: &str) {}
fn noop_tool_finished(_: &str, _: &str) {}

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
        "play_music" | "play_playlist" | "play_playlist_track" => true,
        "play_set" => !args["queue_only"].as_bool().unwrap_or(false),
        "spotify_control" => matches!(args["command"].as_str(), Some("resume" | "play")),
        "media_control" => matches!(args["action"].as_str(), Some("play")),
        _ => false,
    }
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
    let mut metrics = LlmTurnMetrics::default();

    // Let the model pick and chain tools. Only the final safety round forbids
    // calls so the turn always ends with a spoken answer.
    for round in 0..MAX_TOOL_ROUNDS {
        if interrupted.load(Ordering::Relaxed) {
            return (Err(anyhow::anyhow!("interrupted")), metrics);
        }
        let mode = round_mode(round);
        let final_round = mode == ToolMode::None;
        if final_round {
            // Some models return an empty message when tools are forbidden but
            // the history ends with tool results. Ask for the summary directly.
            history.push(json!({
                "role": "user",
                "content": "Ответь пользователю по уже найденным данным. Не вызывай инструменты."
            }));
        }

        let streamed = stream_once(
            client,
            cfg,
            history,
            callbacks.on_sentence,
            interrupted,
            mode,
            round + 1,
        )
        .await;
        if final_round {
            history.pop();
        }
        let (content, calls, round_metrics) = match streamed {
            Ok(tuple) => tuple,
            Err(err) => return (Err(err), metrics),
        };
        metrics.rounds.push(round_metrics);

        if calls.is_empty() || final_round {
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

        history.push(json!({
            "role": "assistant",
            "content": if content.is_empty() { Value::Null } else { json!(content) },
            "tool_calls": calls_json
        }));

        for call in &calls {
            if interrupted.load(Ordering::Relaxed) {
                return (Err(anyhow::anyhow!("interrupted")), metrics);
            }
            let key = format!("{}:{}", call.name, call.args.trim().to_lowercase());
            let result = if seen.insert(key) {
                (callbacks.on_tool_started)(&call.name);
                let outcome = match cancellable(
                    interrupted,
                    tools::execute_timed(client, cfg, &call.name, &call.args),
                )
                .await
                {
                    Some(outcome) => outcome,
                    None => return (Err(anyhow::anyhow!("interrupted")), metrics),
                };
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
                (callbacks.on_tool_finished)(&call.name, &summary);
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
                    capture_ms: outcome.capture_ms,
                    vision_http_ms: outcome.vision_http_ms,
                });
                if !outcome.output.starts_with("Ошибка инструмента")
                    && call_starts_media(&call.name, &call.args)
                {
                    metrics.started_media = true;
                }
                outcome.output
            } else {
                "Этот запрос уже выполнялся в текущем ходе. Используй уже полученные данные и ответь пользователю.".to_string()
            };
            let preview = result.lines().next().unwrap_or("");
            tool_notes.push(format!("{} -> {}", call.name, truncate(preview, 120)));
            history.push(json!({
                "role": "tool",
                "tool_call_id": call.id,
                "content": result
            }));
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
    image_base64: &str,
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
                    "url": format!("data:image/jpeg;base64,{image_base64}")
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

/// Send one image to the optional vision endpoint and return the text answer.
pub async fn analyze_image(
    client: &reqwest::Client,
    cfg: &Config,
    image_base64: &str,
    prompt: &str,
    max_tokens: u32,
) -> Result<String> {
    let body = vision_body(
        &cfg.vision_model,
        prompt,
        image_base64,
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
    interrupted: &AtomicBool,
    mode: ToolMode,
    round_num: usize,
) -> Result<(String, Vec<Call>, LlmRoundMetrics)> {
    let round_started = Instant::now();
    let mut body = request_body(
        &cfg.model,
        history,
        cfg.max_tokens,
        cfg.temperature,
        cfg.reasoning_effort.as_deref(),
    );

    match mode {
        ToolMode::Auto => {
            body["tools"] = tools::schema();
            body["tool_choice"] = json!("auto");
        }
        ToolMode::None => {
            // Keep the tools declared but forbid calls: some models return an
            // empty message if the history has tool_calls but no tools at all.
            body["tools"] = tools::schema();
            body["tool_choice"] = json!("none");
        }
    }

    let url = cfg.chat_url();
    let mut request = client
        .post(&url)
        .header(reqwest::header::USER_AGENT, "jarvis-rs/0.1");
    if let Some(authorization) = api_key_header(&cfg.api_key) {
        request = request.header(reqwest::header::AUTHORIZATION, authorization);
    }
    if wants_opencode_session(&url) {
        request = request.header("x-opencode-session", "jarvis-voice");
    }
    let request_started = Instant::now();
    let response = match cancellable(interrupted, request.json(&body).send()).await {
        Some(response) => response?,
        None => bail!("interrupted"),
    };

    if !response.status().is_success() {
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        bail!("llm HTTP {status}: {text}");
    }

    let mut stream = response.bytes_stream();
    let mut pending: Vec<u8> = Vec::new();
    let mut content = String::new();
    let mut calls: BTreeMap<usize, Acc> = BTreeMap::new();
    let mut splitter = Splitter::new();
    let mut ttft_ms: Option<u64> = None;
    let first_sentence_ms: OnceLock<u64> = OnceLock::new();
    let say_timed = |sentence: &str| {
        let _ = first_sentence_ms.get_or_init(|| round_started.elapsed().as_millis() as u64);
        say(sentence);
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

            if let Some(text) = delta.get("content").and_then(Value::as_str) {
                if !text.is_empty() && ttft_ms.is_none() {
                    ttft_ms = Some(request_started.elapsed().as_millis() as u64);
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

    let total_ms = round_started.elapsed().as_millis() as u64;
    let round_metrics = LlmRoundMetrics {
        round: round_num,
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

    Ok((content, calls, round_metrics))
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
        MAX_TOOL_ROUNDS, Splitter, ToolMode, api_key_header, compact_history, parse_dsml_calls,
        request_body, round_mode, strip_dsml, vision_body, wants_opencode_session,
    };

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
        let without = vision_body("vision-model", "Опиши экран", "abc123", 800, 0.7, None);
        assert_eq!(without["model"], "vision-model");
        assert_eq!(without["messages"][0]["content"][0]["text"], "Опиши экран");
        assert_eq!(
            without["messages"][0]["content"][1]["image_url"]["url"],
            "data:image/jpeg;base64,abc123"
        );
        assert!(without.get("reasoning_effort").is_none());

        let with = vision_body("vision-model", "Опиши", "abc", 800, 0.7, Some("none"));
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
            "content": "base\n\n[Tools]\n- play_music -> badCurt — Rolls-Royce"
        });
        let rebuilt = super::carry_tool_context(
            Some(&previous),
            json!({"role": "system", "content": "fresh base"}),
        );
        let content = rebuilt["content"].as_str().unwrap();
        assert!(content.starts_with("fresh base"));
        assert!(content.contains("[Tools]"));
        assert!(content.contains("play_music -> badCurt"));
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
}
