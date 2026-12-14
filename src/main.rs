use std::time::Instant;

use anyhow::Result;
use jarvis_rs::config::{self, Config};
use jarvis_rs::engine::{
    self, AssistantState, EngineCommand, EngineEvent, JarvisEngine, TranscriptSource, TurnMetrics,
};
use jarvis_rs::{audio, llm, mcp, stt, tools, tts, wake};

#[tokio::main]
async fn main() -> Result<()> {
    let env_file = config::resolve_runtime_path(".env");
    // The project .env is canonical: it must win over a stale TTS_ENGINE or
    // other variable inherited from the terminal that launched JARVIS.
    if env_file.exists() {
        if let Err(err) = dotenvy::from_path_override(&env_file) {
            eprintln!(
                "warning: не удалось загрузить {}: {err}",
                env_file.display()
            );
        }
    } else {
        let example = env_file
            .with_file_name(".env.example")
            .display()
            .to_string();
        eprintln!(
            "JARVIS first run: .env not found at {}. Copy {} to {} and set \
             LLM_API_KEY / LLM_URL before starting.",
            env_file.display(),
            example,
            env_file.display()
        );
    }

    let args: Vec<String> = std::env::args().skip(1).collect();
    let cfg = Config::from_env()?;
    cfg.publish();

    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(120))
        .tcp_nodelay(true)
        .build()?;

    if args.first().map(String::as_str) == Some("--config") {
        for line in cfg.config_report() {
            println!("{line}");
        }
        return Ok(());
    }

    if args.first().map(String::as_str) == Some("--tts-test") {
        let tts = tts::Tts::spawn(cfg.clone());
        tts.warmup();
        std::thread::sleep(std::time::Duration::from_secs(4));
        let handle = tts.handle();
        tts.say(
            "Это длинная проверочная фраза, которая должна произноситься несколько секунд, \
             чтобы можно было проверить прерывание воспроизведения на середине.",
        );
        std::thread::sleep(std::time::Duration::from_secs(3));
        let started = Instant::now();
        handle.stop();
        drop(handle);
        tts.finish();
        println!("stop took {:.2} s", started.elapsed().as_secs_f32());
        return Ok(());
    }

    if args.first().map(String::as_str) == Some("--monitor")
        || args.first().map(String::as_str) == Some("--mic")
    {
        let secs: f32 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(10.0);
        audio::monitor(&cfg, secs)?;
        return Ok(());
    }

    if args.first().map(String::as_str) == Some("--scan") {
        let secs: f32 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(1.0);
        audio::scan_inputs(secs)?;
        return Ok(());
    }

    if args.first().map(String::as_str) == Some("--list-devices") {
        list_input_devices()?;
        return Ok(());
    }

    if args.first().map(String::as_str) == Some("--record") {
        let secs: f32 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(3.0);
        let path = args
            .get(2)
            .cloned()
            .unwrap_or_else(|| "rec.wav".to_string());
        println!("Записываю {secs} с...");
        audio::record_diagnostic(
            &cfg,
            std::time::Duration::from_secs_f32(secs),
            std::path::Path::new(&path),
        )?;
        println!("Файл: {path}");
        return Ok(());
    }

    if args.first().map(String::as_str) == Some("--stt-bench") {
        stt::warmup(&cfg);
        for file in &args[1..] {
            let started = Instant::now();
            let text = stt::transcribe(&cfg, std::path::Path::new(file))?;
            println!(
                "{}: {:.2} s -> [{}]",
                file,
                started.elapsed().as_secs_f32(),
                text
            );
        }
        return Ok(());
    }

    if args.first().map(String::as_str) == Some("--stt") {
        let path = args
            .get(1)
            .cloned()
            .unwrap_or_else(|| "test.wav".to_string());
        let text = stt::transcribe(&cfg, std::path::Path::new(&path))?;
        println!("[{text}]");
        return Ok(());
    }

    if args.first().map(String::as_str) == Some("--wake-test")
        || args.first().map(String::as_str) == Some("--wake-sim")
    {
        let path = args
            .get(1)
            .cloned()
            .unwrap_or_else(|| "test.wav".to_string());
        wake::test_wav(&cfg, std::path::Path::new(&path))?;
        return Ok(());
    }

    if args.first().map(String::as_str) == Some("--wav") {
        let path = args
            .get(1)
            .cloned()
            .unwrap_or_else(|| "test.wav".to_string());
        let text = stt::transcribe(&cfg, std::path::Path::new(&path))?;
        println!("Ты: {text}");
        let answer = ask_with_console_tools(&client, &cfg, &text).await?;
        println!("Джарвис: {answer}");
        return Ok(());
    }

    if args.first().map(String::as_str) == Some("--say") {
        let text = args[1..].join(" ");
        let tts = tts::Tts::spawn(cfg.clone());
        tts.say(&text);
        tts.finish();
        return Ok(());
    }

    if args.first().map(String::as_str) == Some("--tts-bench") {
        // Each argument is a separate sentence, like the streaming LLM path.
        let tts = tts::Tts::spawn(cfg.clone());
        tts.warmup();
        let started = Instant::now();
        for sentence in &args[1..] {
            tts.say(sentence);
        }
        tts.finish();
        println!("tts: {:.2} с", started.elapsed().as_secs_f32());
        return Ok(());
    }

    if args.first().map(String::as_str) == Some("--tool-search") {
        let query = args[1..].join(" ");
        let raw = serde_json::json!({"query": query}).to_string();
        let out = tools::execute(&client, &cfg, "web_search", &raw).await;
        println!("{out}");
        return Ok(());
    }

    if args.first().map(String::as_str) == Some("--mcp-test") {
        mcp::init().await;
        let schemas = mcp::schemas();
        println!("MCP tools: {}", schemas.len());
        for schema in schemas {
            let function = &schema["function"];
            println!(
                "  {} — {}",
                function["name"].as_str().unwrap_or("?"),
                function["description"].as_str().unwrap_or("")
            );
        }
        return Ok(());
    }

    if args.first().map(String::as_str) == Some("--http-test") {
        let url = args
            .get(1)
            .cloned()
            .unwrap_or_else(|| "https://html.duckduckgo.com/html/?q=rust".to_string());
        match client
            .get(&url)
            .header(reqwest::header::USER_AGENT, "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Safari/537.36")
            .send()
            .await
        {
            Ok(resp) => println!("status: {}", resp.status()),
            Err(err) => eprintln!("error: {:#}", anyhow::Error::new(err)),
        }
        return Ok(());
    }

    if let Some(pos) = args.iter().position(|arg| arg == "--ask") {
        let question = args[pos + 1..].join(" ");
        if question.trim().is_empty() {
            eprintln!("usage: jarvis-rs --ask \"question\"");
            return Ok(());
        }
        let answer = ask_with_console_tools(&client, &cfg, &question).await?;
        println!("\n{answer}");
        return Ok(());
    }

    run_interactive(cfg).await
}

async fn ask_with_console_tools(
    client: &reqwest::Client,
    cfg: &Config,
    question: &str,
) -> Result<String> {
    let ignore = |_: &str| {};
    let ignore_delta = |_: &str| {};
    let ignore_reasoning = |_: &str| {};
    let ignore_status = |_: &str, _: &str| {};
    let on_tool_started = |name: &str, detail: &str| {
        if detail.is_empty() {
            println!("  [tool] {name}");
        } else {
            println!("  [tool] {name}: {detail}");
        }
    };
    let on_tool_finished = |name: &str, summary: &str, sources: &[tools::SourceLink]| {
        println!("  [tool] {name} -> {summary}");
        if !sources.is_empty() {
            println!("  [tool] {name}: {} sources", sources.len());
        }
    };
    let callbacks = llm::TurnCallbacks {
        on_sentence: &ignore,
        on_delta: &ignore_delta,
        on_reasoning: &ignore_reasoning,
        on_status: &ignore_status,
        on_tool_started: &on_tool_started,
        on_tool_finished: &on_tool_finished,
    };
    let outcome = engine::ask_once_with_metrics(client, cfg, question, &callbacks).await?;
    println!("{}", perf_line(&outcome.metrics));
    Ok(outcome.answer)
}

async fn run_interactive(cfg: Config) -> Result<()> {
    println!("JARVIS — голосовой ассистент");
    println!(
        "модель: {}  |  распознавание: {}  |  голос: {}",
        cfg.model,
        stt_label(&cfg),
        voice_label(&cfg)
    );
    println!(
        "wake: «{}»  |  Enter — слушать  |  M — mute  |  Space/Esc — стоп  |  Q — выход\n",
        cfg.wake_words.join(" / ")
    );

    let handle = JarvisEngine::start(cfg)?;
    let mut events = handle.subscribe();
    let renderer = tokio::spawn(async move {
        loop {
            match events.recv().await {
                Ok(event) => render_event(event),
                Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                    eprintln!("[events] skipped {skipped}");
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });

    let commands = handle.command_sender();
    std::thread::spawn(move || {
        use crossterm::event::{self, Event, KeyCode, KeyEventKind};
        while let Ok(Event::Key(key)) = event::read() {
            if key.kind != KeyEventKind::Press {
                continue;
            }
            let command = match key.code {
                KeyCode::Enter => Some(EngineCommand::TriggerListen),
                KeyCode::Char(' ') | KeyCode::Esc => Some(EngineCommand::InterruptSpeech),
                KeyCode::Char('m') | KeyCode::Char('M') => Some(EngineCommand::ToggleMute),
                KeyCode::Char('q') | KeyCode::Char('Q') => {
                    let _ = commands.send(EngineCommand::Shutdown);
                    break;
                }
                _ => None,
            };
            if let Some(command) = command
                && commands.send(command).is_err()
            {
                break;
            }
        }
    });

    let result = handle.wait().await;
    let _ = renderer.await;
    result
}

fn render_event(event: EngineEvent) {
    match event {
        EngineEvent::StateChanged(AssistantState::Listening) => println!("Слушаю..."),
        EngineEvent::StateChanged(AssistantState::Muted) => println!("Звук выключен."),
        EngineEvent::StateChanged(AssistantState::Idle) => {}
        EngineEvent::StateChanged(AssistantState::Thinking) => {}
        EngineEvent::StateChanged(AssistantState::Speaking) => {}
        EngineEvent::AudioLevel { .. } => {}
        EngineEvent::Transcript { text, .. } => println!("Ты: {text}"),
        EngineEvent::AssistantSentence(_)
        | EngineEvent::AssistantDelta(_)
        | EngineEvent::AssistantReasoningDelta(_)
        | EngineEvent::Status { .. }
        | EngineEvent::NowPlaying(_) => {}
        EngineEvent::TurnPerf(metrics) => println!("{}", perf_line(&metrics)),
        EngineEvent::AssistantReply {
            text,
            reasoning: _,
            llm_ttft_ms,
            tts_first_ms,
            total_ms,
            interrupted,
        } => {
            println!(
                "Джарвис (ttfa {:.1} s, tts {:.1} s, всего {:.1} s): {text}{}",
                llm_ttft_ms as f32 / 1_000.0,
                tts_first_ms as f32 / 1_000.0,
                total_ms as f32 / 1_000.0,
                if interrupted {
                    " (прервано)"
                } else {
                    ""
                }
            );
        }
        EngineEvent::ToolStarted { name, detail } => {
            if detail.is_empty() {
                println!("  [tool] {name}");
            } else {
                println!("  [tool] {name}: {detail}");
            }
        }
        EngineEvent::ToolFinished {
            name,
            summary,
            sources,
        } => {
            println!("  [tool] {name} -> {summary}");
            if !sources.is_empty() {
                println!("  [tool] {name}: {} sources", sources.len());
            }
        }
        EngineEvent::ReminderFired { label, .. } => println!("Напоминание: {label}"),
        EngineEvent::BargeModeChanged(mode) => {
            println!("Режим barge-in: {}.", mode.as_str());
        }
        EngineEvent::TtsVolumeChanged(volume) => {
            println!("Громкость JARVIS: {}%.", (volume * 100.0).round() as u8);
        }
        EngineEvent::Error(err) => eprintln!("Ошибка: {err}"),
    }
}

fn perf_line(metrics: &TurnMetrics) -> String {
    let origin = match metrics.origin {
        TranscriptSource::Voice => "voice",
        TranscriptSource::Text => "text",
    };
    let mut line = format!(
        "[{}] [perf] {origin} total={}ms",
        config::log_timestamp(),
        metrics.total_ms
    );
    if let Some(first) = metrics.first_audio_from_turn_ms {
        line.push_str(&format!(" first_audio={first}ms"));
    }
    if let Some(e2e) = metrics.voice_e2e_ms {
        line.push_str(&format!(" voice_e2e={e2e}ms"));
    }
    if metrics.origin == TranscriptSource::Voice {
        line.push_str(&format!(
            " | vad speech={}ms tail={}ms | stt {} stt={}ms aliases={}ms",
            metrics.vad_speech_ms,
            metrics.vad_tail_ms,
            if metrics.stt_engine.is_empty() {
                "?"
            } else {
                &metrics.stt_engine
            },
            metrics.stt_ms,
            metrics.aliases_ms
        ));
    }
    if metrics.duck_ms > 0 || metrics.prompt_memory_ms > 0 {
        line.push_str(&format!(
            " | setup duck={}ms prompt_memory={}ms",
            metrics.duck_ms, metrics.prompt_memory_ms
        ));
    }
    if !metrics.llm_rounds.is_empty() {
        let rounds = metrics
            .llm_rounds
            .iter()
            .map(|round| {
                format!(
                    "r{}(ttft={}ms, first={}, total={}ms)",
                    round.round,
                    round.ttft_ms,
                    round
                        .first_sentence_ms
                        .map(|ms| format!("{ms}ms"))
                        .unwrap_or_else(|| "-".to_string()),
                    round.total_ms
                )
            })
            .collect::<Vec<_>>()
            .join(" ");
        line.push_str(&format!(" | llm {rounds}"));
    }
    if !metrics.tools.is_empty() {
        let tools = metrics
            .tools
            .iter()
            .map(|tool| match (tool.capture_ms, tool.vision_http_ms) {
                (Some(capture), Some(http)) => format!(
                    "{}={}ms(capture={}ms, vision_http={}ms)",
                    tool.name, tool.duration_ms, capture, http
                ),
                _ => format!("{}={}ms", tool.name, tool.duration_ms),
            })
            .collect::<Vec<_>>()
            .join(" ");
        line.push_str(&format!(" | tools {tools}"));
    }
    if let Some(engine) = &metrics.tts_engine {
        line.push_str(&format!(" | tts {engine}"));
        if let Some(synth) = metrics.tts_synth_first_ms {
            line.push_str(&format!(" synth_first={synth}ms"));
        }
        if let Some(lag) = metrics.tts_playback_lag_ms {
            line.push_str(&format!(" playback_lag={lag}ms"));
        }
        if !metrics.tts_utterances.is_empty() {
            let per_sentence = metrics
                .tts_utterances
                .iter()
                .map(|utterance| format!("{}/{}ms", utterance.engine, utterance.synth_ms))
                .collect::<Vec<_>>()
                .join(", ");
            line.push_str(&format!(" utterances=[{per_sentence}]"));
        }
    }
    line
}

fn stt_label(cfg: &Config) -> &'static str {
    if cfg.stt_mode == config::SpeechMode::Api {
        "API"
    } else if cfg.stt_engine.starts_with("gigaam") {
        "GigaAM-v4"
    } else if cfg.stt_engine == "parakeet" {
        "Parakeet-TDT 0.6B v3"
    } else {
        "Qwen3-ASR 1.7B INT8"
    }
}

fn voice_label(cfg: &Config) -> String {
    if cfg.tts_mode == config::SpeechMode::Api {
        return format!(
            "{}:{}:{}",
            cfg.tts_api_provider, cfg.tts_api_model, cfg.tts_api_voice
        );
    }
    match cfg.tts_engine.as_str() {
        "silero" => format!("silero:{}", cfg.silero_speaker),
        "supertonic" => format!("supertonic:{}", cfg.supertonic_voice),
        _ => format!(
            "piper:{}",
            cfg.piper_voice
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
        ),
    }
}

fn list_input_devices() -> Result<()> {
    use cpal::traits::HostTrait;

    let host = cpal::default_host();
    let default = host.default_input_device().map(|device| device.to_string());
    let devices: Vec<cpal::Device> = host.input_devices()?.collect();
    println!("input devices: {}", devices.len());
    for (index, device) in devices.iter().enumerate() {
        let name = device.to_string();
        let marker = if default.as_deref() == Some(name.as_str()) {
            " [default]"
        } else {
            ""
        };
        println!("[{index:2}] {name}{marker}");
    }
    Ok(())
}
