use std::collections::BTreeMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use anyhow::{Result, bail};
use futures_util::StreamExt;
use regex::Regex;
use serde_json::{Value, json};

use crate::{config::Config, tools};

const MAX_TOOL_ROUNDS: usize = 3;
const MAX_HISTORY_MSGS: usize = 16;

#[derive(Clone, Copy)]
enum ToolMode {
    Auto,
    None,
    Force(&'static str),
}

/// Requests that must go through play_music, even if the model would rather
/// just answer "Включаю ...".
fn is_music_intent(text: &str) -> bool {
    let low = text.to_lowercase();

    // Explicit refusal or a different device/task: never force play_music.
    let blockers = [
        "не включай",
        "не включи",
        "не надо включать",
        "не играй",
        "без музыки",
        "будильник",
        "таймер",
        "напомни",
        "напоминание",
        "свет",
        "громкость",
        "погод",
        "новост",
        "курс",
        "переведи",
        "посчитай",
        "сколько будет",
        "очеред",
        "пауза",
        "паузу",
        "продолжи",
        "следующий",
        "предыдущий",
        "громче",
        "тише",
        "устройств",
        "переключи",
        "ai dj",
        "aidj",
        "play dj",
        "режим dj",
        "automix",
        "crossfade",
        "smart shuffle",
        "shuffle",
        "повтор",
        "repeat",
        "перемот",
        "seek",
        "git",
        "docker",
        "curl",
        "терминал",
        "команд",
        "файл",
        "папк",
        "readme",
        "прочитай",
        "запиши",
        "создай",
        "плейлист",
        "playlist",
        "наушник",
        "колонк",
        "устройство вывода",
        "audio",
        "звук",
    ];
    if blockers.iter().any(|word| low.contains(word)) {
        return false;
    }

    let questions = [
        "какая",
        "какой",
        "что такое",
        "почему",
        "когда",
        "сколько",
        "последняя вышедшая",
        "кто такой",
    ];
    if questions.iter().any(|word| low.contains(word)) {
        return false;
    }

    // "Открой Spotify" is an app-open request, not a request to play music.
    let stripped = low.trim();
    if (stripped.starts_with("открой") || stripped.starts_with("запусти"))
        && stripped.contains("spotify")
        && !["включи", "трек", "песн", "альбом", "музык"]
            .iter()
            .any(|word| stripped.contains(word))
    {
        return false;
    }

    let music_words = [
        "музык",
        "песн",
        "трек",
        "альбом",
        "spotify",
        "спотифай",
        "джаз",
        "плейлист",
    ];
    if music_words.iter().any(|word| low.contains(word)) {
        return true;
    }

    // "Включи X" without a music noun: only for short imperative phrases.
    let words = low.split_whitespace().count();
    if low.starts_with("ключи ") && words <= 5 {
        return true;
    }
    let verbs = ["включи", "включ", "вруби", "поставь", "играй"];
    verbs.iter().any(|word| low.contains(word)) && words <= 8
}

/// Fresh game/tech facts that the model tends to answer from stale memory.
/// Force a web search on the first round instead of hoping the prompt works.
fn needs_web_search(text: &str) -> bool {
    let low = text.to_lowercase().replace('ё', "е");
    let words = low
        .split(|ch: char| !ch.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>();

    if words
        .iter()
        .any(|word| matches!(*word, "gta" | "gta6" | "гта" | "гта6"))
    {
        return true;
    }

    words.iter().any(|word| {
        word.starts_with("сборк")
            || word.starts_with("порт")
            || matches!(
                *word,
                "релиз"
                    | "выход"
                    | "выйдет"
                    | "патч"
                    | "обновление"
                    | "цена"
                    | "стоимость"
                    | "новости"
                    | "пк"
                    // Unofficial GTA 6 PC port builds.
                    | "cnf"
                    | "larp"
                    | "leonida"
                    | "americas"
                    | "victory"
                    | "whiplash"
                    | "portwatch"
                    | "xcl"
                    | "cgbj"
            )
    })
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
            // One synthesis per sentence: splitting on every comma made the
            // voice pause between clauses while the next WAV was generated.
            if (matches!(ch, '.' | '!' | '?' | '…' | '\n') && !decimal_dot) || long {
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
        let text = std::mem::take(&mut self.buf);
        let trimmed = text.trim();
        // Skip punctuation/emoji-only tails: Silero fails on empty input.
        if !trimmed.is_empty()
            && !trimmed.contains("<|DSML|")
            && !trimmed.contains("<｜DSML｜")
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
    say: &dyn Fn(&str),
    interrupted: &AtomicBool,
) -> Result<String> {
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut force_answer = false;

    let last_user = history
        .iter()
        .rev()
        .find(|msg| msg["role"] == "user")
        .and_then(|msg| msg["content"].as_str())
        .unwrap_or("");
    let force_music = is_music_intent(last_user);
    let force_search = !force_music && needs_web_search(last_user);

    for round in 0..=MAX_TOOL_ROUNDS {
        // Last round: no tools at all, the model must answer with what it has.
        // As soon as one tool batch returns usable data we also go straight to
        // the answer instead of letting the model search again.
        let allow_tools = !force_answer && round < MAX_TOOL_ROUNDS;
        if !allow_tools {
            // Some models answer with an empty message when tools are
            // forbidden but the history expects another tool call. A direct
            // request to summarise the findings fixes that.
            history.push(json!({
                "role": "user",
                "content": "Ответь пользователю по уже найденным данным. Не вызывай инструменты."
            }));
        }
        let mode = if !allow_tools {
            ToolMode::None
        } else if round == 0 && force_music {
            ToolMode::Force("play_music")
        } else if round == 0 && force_search {
            ToolMode::Force("web_search")
        } else {
            ToolMode::Auto
        };
        let round_started = Instant::now();
        let streamed = stream_once(client, cfg, history, say, interrupted, mode).await;
        if !allow_tools {
            history.pop();
        }
        let (content, calls) = streamed?;
        println!(
            "  [llm] раунд {}: {:.1} s",
            round + 1,
            round_started.elapsed().as_secs_f32()
        );

        if calls.is_empty() || !allow_tools {
            let final_text = if content.trim().is_empty() {
                "Не удалось получить ответ по найденным данным.".to_string()
            } else {
                content
            };
            history.push(json!({"role": "assistant", "content": final_text}));
            compact_history(history);
            return Ok(final_text);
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
            let key = format!("{}:{}", call.name, call.args.trim().to_lowercase());
            let tool_started = Instant::now();
            let result = if seen.insert(key) {
                tools::execute(client, cfg, &call.name, &call.args).await
            } else {
                "Этот запрос уже выполнялся в текущем ходе. Используй уже полученные данные и ответь пользователю.".to_string()
            };
            if !result.starts_with("Ошибка инструмента")
                && !result.starts_with("Поиск не дал")
                && !call.name.contains("__")
                && call.name != "web_search"
            {
                // Built-in tools usually finish in one round. MCP and web_search
                // often need a follow-up (search -> corrected play), so leave
                // them room until the round limit.
                force_answer = true;
            }
            let preview = result.lines().next().unwrap_or("");
            println!(
                "  [tool] {} ({:.1} s) -> {}",
                call.name,
                tool_started.elapsed().as_secs_f32(),
                truncate(preview, 90)
            );
            history.push(json!({
                "role": "tool",
                "tool_call_id": call.id,
                "content": result
            }));
        }
    }

    unreachable!("loop always returns on the last round")
}

/// Keep the dialogue, throw away the tool scaffolding of finished turns.
///
/// Raw search dumps are only needed while the model is composing the current
/// answer. Keeping them forever bloats the context, slows the gateway down and
/// makes the model re-search instead of using what it already has.
fn compact_history(history: &mut Vec<Value>) {
    let mut kept: Vec<Value> = Vec::new();

    for msg in history.iter() {
        match msg["role"].as_str().unwrap_or("") {
            "system" | "user" => kept.push(msg.clone()),
            "assistant" => {
                let has_calls = msg.get("tool_calls").is_some();
                let has_text = msg["content"]
                    .as_str()
                    .map(|text| !text.trim().is_empty())
                    .unwrap_or(false);
                if !has_calls && has_text {
                    kept.push(msg.clone());
                }
            }
            _ => {}
        }
    }

    if kept.len() > MAX_HISTORY_MSGS + 1 {
        let excess = kept.len() - (MAX_HISTORY_MSGS + 1);
        kept.drain(1..=excess);
    }

    // Never start the kept context with an assistant message.
    while kept.len() > 2 && kept[1]["role"] != "user" {
        kept.remove(1);
    }

    *history = kept;
}

async fn stream_once(
    client: &reqwest::Client,
    cfg: &Config,
    history: &[Value],
    say: &dyn Fn(&str),
    interrupted: &AtomicBool,
    mode: ToolMode,
) -> Result<(String, Vec<Call>)> {
    let mut body = json!({
        "model": cfg.model,
        "messages": history,
        "stream": true,
        "reasoning_effort": "none",
        "temperature": 0.7,
        "max_tokens": 300
    });

    match mode {
        ToolMode::Auto => {
            body["tools"] = tools::schema();
            body["tool_choice"] = json!("auto");
        }
        ToolMode::Force(name) => {
            body["tools"] = tools::schema();
            body["tool_choice"] = json!({
                "type": "function",
                "function": {"name": name}
            });
        }
        ToolMode::None => {
            // Keep the tools declared but forbid calls: some models return an
            // empty message if the history has tool_calls but no tools at all.
            body["tools"] = tools::schema();
            body["tool_choice"] = json!("none");
        }
    }

    let response = client
        .post(cfg.chat_url())
        .header(
            reqwest::header::AUTHORIZATION,
            format!("Bearer {}", cfg.api_key),
        )
        .header(reqwest::header::USER_AGENT, "jarvis-rs/0.1")
        .header("x-opencode-session", "jarvis-voice")
        .json(&body)
        .send()
        .await?;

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

    while let Some(chunk) = stream.next().await {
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
                content.push_str(text);
                splitter.push(text, say);
            }

            if let Some(tcs) = delta.get("tool_calls").and_then(Value::as_array) {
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

    let mut calls: Vec<Call> = calls
        .into_values()
        .map(|acc| Call {
            id: acc.id,
            name: acc.name,
            args: acc.args,
        })
        .collect();

    if calls.is_empty() && (content.contains("<|DSML|") || content.contains("<｜DSML｜")) {
        let parsed = parse_dsml_calls(&content);
        if !parsed.is_empty() {
            content = strip_dsml(&content);
            calls = parsed;
        }
    }

    splitter.flush(say);

    Ok((content, calls))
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
    use super::{Splitter, needs_web_search, parse_dsml_calls, strip_dsml};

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
    fn detects_fresh_game_topics() {
        assert!(needs_web_search(
            "Какие сейчас топовые сборки ПК для GTA 6?"
        ));
        assert!(needs_web_search("Когда выйдет GTA 6 на ПК?"));
        assert!(needs_web_search("Какие есть порты GTA 6?"));
        assert!(needs_web_search(
            "Какие сейчас топовые сборки-порты GTA 6 на ПК, CNF или Leonida Americas?"
        ));
        assert!(needs_web_search("Что там по CNF для GTA 6?"));
        assert!(needs_web_search("Leonida ещё жив?"));
        assert!(needs_web_search("Какой патч в Dota 2 сейчас?"));
        assert!(!needs_web_search("Привет, как дела?"));
        assert!(!needs_web_search("Включи трек Blinding Lights"));
    }

    #[test]
    fn parses_dsml_tool_calls() {
        let text = r#"<|DSML| calls>
<|DSML| invoke name="play_music">
<|DSML| parameter name="query" string="true">MORGENSHTERN Dead Sea Live</|DSML| parameter>
<|DSML| parameter name="album" string="false">true</|DSML| parameter>
</|DSML| invoke>
</|DSML| calls>"#;

        let calls = parse_dsml_calls(text);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "play_music");
        assert!(calls[0].args.contains("MORGENSHTERN"));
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
             {open} parameter name=\"playlist\" string=\"true\">badCurt{close} parameter>\n\
             {close} invoke>\n{close} calls>"
        );
        let calls = parse_dsml_calls(&text);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "play_playlist");
        assert!(calls[0].args.contains("badCurt"));
        assert_eq!(strip_dsml(&text), "");
    }
}
