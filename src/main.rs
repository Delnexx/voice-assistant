mod android_dj;
mod audio;
mod audio_output;
mod config;
mod llm;
mod mcp;
mod stt;
mod tools;
mod tts;
mod wake;

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use anyhow::Result;
use serde_json::{Value, json};

use config::Config;
use tts::Tts;

#[tokio::main]
async fn main() -> Result<()> {
    let env_file = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".env");
    // The project .env is canonical: it must win over a stale TTS_ENGINE or
    // other variable inherited from the terminal that launched JARVIS.
    if let Err(err) = dotenvy::from_path_override(&env_file) {
        eprintln!(
            "warning: не удалось загрузить {}: {err}",
            env_file.display()
        );
    }

    let args: Vec<String> = std::env::args().skip(1).collect();
    let cfg = Config::from_env()?;

    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(120))
        .build()?;

    if args.first().map(String::as_str) == Some("--config") {
        println!("JARVIS_MODEL={}", cfg.model);
        println!("STT_ENGINE={}", cfg.stt_engine);
        println!("STT_FALLBACK_QWEN={}", cfg.stt_fallback_qwen);
        println!("GIGAAM_BIN={}", cfg.gigaam_bin.display());
        println!("GIGAAM_MODEL={}", cfg.gigaam_model.display());
        println!("GIGAAM_THREADS={}", cfg.gigaam_threads);
        println!("GIGAAM_LANGUAGE={}", cfg.gigaam_language);
        println!("QWEN_ASR_DIR={}", cfg.qwen_asr_dir.display());
        println!("QWEN_ASR_PROVIDER={}", cfg.qwen_asr_provider);
        println!("QWEN_ASR_THREADS={}", cfg.qwen_asr_threads);
        println!("QWEN_ASR_MAX_NEW_TOKENS={}", cfg.qwen_asr_max_new_tokens);
        println!("QWEN_ASR_DEBUG={}", cfg.qwen_asr_debug);
        println!(
            "QWEN_ASR_LANGUAGE={}",
            cfg.qwen_asr_language.as_deref().unwrap_or("auto")
        );
        println!("PIPER_LENGTH_SCALE={}", cfg.piper_length);
        println!("TTS_ENGINE={}", cfg.tts_engine);
        println!("SUPERTONIC_VOICE={}", cfg.supertonic_voice);
        println!("SUPERTONIC_PYTHON={}", cfg.supertonic_python.display());
        println!("BARGE_IN={}", cfg.barge_in);
        println!("CONTINUOUS_CHAT={}", cfg.continuous_chat);
        println!("WAKE_WORDS={}", cfg.wake_words.join(","));
        println!("WAKE_MIN_RMS={}", cfg.wake_min_rms);
        println!("WAKE_SILENCE_MS={}", cfg.wake_silence_ms);
        println!("WAKE_TIMEOUT_SECS={}", cfg.wake_timeout_secs);
        println!("WAKE_DEBUG={}", cfg.wake_debug);
        return Ok(());
    }

    if args.first().map(String::as_str) == Some("--tts-test") {
        let tts = Tts::spawn(cfg.clone());
        tts.warmup();
        std::thread::sleep(std::time::Duration::from_secs(4));
        let handle = tts.handle();
        tts.say(
            "Это длинная проверочная фраза, которая должна произноситься несколько секунд, \
             чтобы можно было проверить прерывание воспроизведения на середине.",
        );
        std::thread::sleep(std::time::Duration::from_secs(3));
        let started = std::time::Instant::now();
        handle.stop();
        drop(handle);
        tts.finish();
        println!("stop took {:.2} s", started.elapsed().as_secs_f32());
        return Ok(());
    }

    if args.first().map(String::as_str) == Some("--monitor") {
        let secs: f32 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(10.0);
        audio::monitor(&cfg, secs)?;
        return Ok(());
    }

    if args.first().map(String::as_str) == Some("--scan") {
        let secs: f32 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(1.0);
        audio::scan_inputs(secs)?;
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

    if args.first().map(String::as_str) == Some("--wake-test") {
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
        mcp::init().await;
        let mut history = vec![system_message()];
        history.push(json!({"role": "user", "content": text}));
        let answer = llm::run_turn(
            &client,
            &cfg,
            &mut history,
            &|_| {},
            &AtomicBool::new(false),
        )
        .await?;
        println!("Джарвис: {answer}");
        return Ok(());
    }

    if args.first().map(String::as_str) == Some("--say") {
        let text = args[1..].join(" ");
        let tts = Tts::spawn(cfg.clone());
        tts.say(&text);
        tts.finish();
        return Ok(());
    }

    if args.first().map(String::as_str) == Some("--tts-bench") {
        // Each argument is a separate sentence, like the streaming LLM path.
        let tts = Tts::spawn(cfg.clone());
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

    if let Some(pos) = args.iter().position(|a| a == "--ask") {
        let question = args[pos + 1..].join(" ");
        if question.trim().is_empty() {
            eprintln!("usage: jarvis-rs --ask \"question\"");
            return Ok(());
        }
        mcp::init().await;
        let mut history = vec![system_message()];
        history.push(json!({"role": "user", "content": question}));

        let answer = llm::run_turn(
            &client,
            &cfg,
            &mut history,
            &|_| {},
            &AtomicBool::new(false),
        )
        .await?;
        println!("\n{answer}");
        return Ok(());
    }

    mcp::init().await;
    voice_loop(&client, &cfg).await
}

/// Speak at most two sentences / ~300 characters of each answer. The full
/// text still goes to the console; only the voice part is capped.
struct TtsLimiter {
    chars: usize,
    sentences: usize,
    muted: bool,
}

impl TtsLimiter {
    fn new() -> Self {
        TtsLimiter {
            chars: 0,
            sentences: 0,
            muted: false,
        }
    }

    fn allow(&mut self, chunk: &str) -> bool {
        if self.muted {
            return false;
        }
        if self.sentences >= 2 || self.chars >= 300 {
            self.muted = true;
            return false;
        }
        self.chars += chunk.chars().count();
        if matches!(chunk.chars().last(), Some('.' | '!' | '?' | '…')) {
            self.sentences += 1;
        }
        true
    }
}

async fn voice_loop(client: &reqwest::Client, cfg: &Config) -> Result<()> {
    println!("JARVIS — голосовой ассистент");
    let voice = match cfg.tts_engine.as_str() {
        "silero" => format!("silero:{}", cfg.silero_speaker),
        "supertonic" => format!("supertonic:{}", cfg.supertonic_voice),
        _ => format!(
            "piper:{}",
            cfg.piper_voice
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
        ),
    };
    let stt_label = if cfg.stt_engine.starts_with("gigaam") {
        "GigaAM-v4 ru/en"
    } else {
        "Qwen3-ASR 1.7B INT8"
    };
    println!(
        "микрофон: {}  |  модель: {}  |  распознавание: {}  |  голос: {}",
        audio::input_name(cfg),
        cfg.model,
        stt_label,
        voice
    );
    if cfg.wake_enabled {
        println!(
            "wake: «{}» — слушаю в фоне  |  Enter — ручной режим  |  Q — выход",
            cfg.wake_words.join(" / ")
        );
        if cfg.continuous_chat {
            println!(
                "режим чата: после ответа слушаю без wake word {} с",
                cfg.wake_timeout_secs
            );
        }
        if cfg.barge_in {
            println!("barge-in: во время ответа скажи «Джарвис» или «стоп/хватит»\n");
        } else {
            println!();
        }
    } else {
        println!("Enter — говорить, Q — выход\n");
    }

    let mut history = vec![system_message()];
    let wav = cfg
        .temp_dir
        .join(format!("input_{}.wav", std::process::id()));

    let tts = Tts::spawn(cfg.clone());
    print!("голос: загружаю {}... ", cfg.tts_engine);
    std::io::stdout().flush()?;
    tts.warmup();
    // Do not start the wake listener until the voice is ready. Otherwise the
    // first wake command window can expire while the TTS model is still
    // loading, and the user hears "Не расслышал" immediately after "Слушаю...".
    tts.wait_idle();
    println!("готово");

    let stt_name = if cfg.stt_engine.starts_with("gigaam") {
        "GigaAM-v4"
    } else {
        "Qwen3-ASR 1.7B INT8"
    };
    print!("stt: загружаю {stt_name}... ");
    std::io::stdout().flush()?;
    stt::warmup(cfg);
    println!("готово");

    let mut wake = if cfg.wake_enabled {
        start_wake(cfg)
    } else {
        None
    };
    let mut next_wake_retry = if wake.is_none() {
        Instant::now() + std::time::Duration::from_secs(10)
    } else {
        Instant::now()
    };
    let mut pending_text: Option<String> = None;

    loop {
        history[0] = system_message();

        if cfg.wake_enabled && wake.as_ref().is_some_and(|handle| !handle.is_alive()) {
            if let Some(mut old) = wake.take() {
                old.stop();
            }
            eprintln!("wake: слушатель остановился, перезапускаю...");
            next_wake_retry = Instant::now();
        }

        if cfg.wake_enabled && wake.is_none() && Instant::now() >= next_wake_retry {
            wake = start_wake(cfg);
            next_wake_retry = Instant::now() + std::time::Duration::from_secs(10);
        }

        let text = if let Some(text) = pending_text.take() {
            text
        } else {
            print!("> ");
            std::io::stdout().flush()?;

            let retry = if cfg.wake_enabled && wake.is_none() {
                Some(next_wake_retry)
            } else {
                None
            };

            match wait_for_input(wake.as_ref(), retry)? {
                Input::Quit => {
                    println!("\nПока.");
                    break;
                }
                Input::Retry => continue,
                Input::WakeDead => {
                    if let Some(mut old) = wake.take() {
                        old.stop();
                    }
                    next_wake_retry = Instant::now();
                    continue;
                }
                Input::Enter => {
                    if let Some(handle) = &wake {
                        handle.pause();
                    }
                    match manual_text(cfg, &wav) {
                        Ok(Some(text)) => text,
                        Ok(None) => {
                            if let Some(handle) = &wake {
                                handle.resume();
                            }
                            continue;
                        }
                        Err(err) => {
                            if err.to_string() == "cancelled" {
                                println!("Запись отменена.");
                            } else {
                                println!("Ошибка: {err}");
                            }
                            if let Some(handle) = &wake {
                                handle.resume();
                            }
                            continue;
                        }
                    }
                }
                Input::Wake => {
                    println!("Слушаю...");
                    if cfg.wake_beep {
                        // Queue the beep, but do not block the command window
                        // on it. Waiting here made the 8-second deadline
                        // expire before the user finished speaking.
                        tts.beep();
                    }
                    match wait_for_command(wake.as_ref(), "Не расслышал.")? {
                        CommandInput::Text(text) => text,
                        CommandInput::Cancel => {
                            if let Some(handle) = &wake {
                                handle.resume();
                            }
                            continue;
                        }
                        CommandInput::Quit => {
                            println!("\nПока.");
                            break;
                        }
                    }
                }
                Input::Command(text) => text,
            }
        };

        if text.trim().is_empty() {
            println!("Не расслышал.");
            if let Some(handle) = &wake {
                handle.resume();
            }
            continue;
        }

        let barge = if cfg.barge_in {
            wake.as_ref().map(|handle| handle.barge_handle())
        } else {
            None
        };
        if cfg.barge_in {
            // Keep the wake listener in Idle mode while the answer is being
            // generated and spoken, so "Джарвис" or "стоп" can interrupt it.
            if let Some(handle) = &wake {
                handle.start_barge();
            }
        } else if let Some(handle) = &wake {
            handle.pause();
        }

        let outcome = run_voice_turn(client, cfg, &tts, &mut history, &text, barge).await;
        if let Some(handle) = &wake {
            handle.stop_barge();
        }

        match outcome {
            TurnOutcome::KeyboardInterrupt => {
                println!("(прервано)\n");
                if !cfg.barge_in {
                    if let Some(handle) = &wake {
                        handle.resume();
                    }
                }
                continue;
            }
            TurnOutcome::BargeCommand(text) => {
                if is_stop_phrase(&text) {
                    println!("Ок, стоп.");
                    if let Some(handle) = &wake {
                        handle.resume();
                    }
                } else {
                    pending_text = Some(text);
                }
                continue;
            }
            TurnOutcome::BargeWake => {
                println!("Слушаю...");
                match wait_for_command(wake.as_ref(), "Не расслышал.")? {
                    CommandInput::Text(text) => {
                        if is_stop_phrase(&text) {
                            println!("Ок, стоп.");
                            if let Some(handle) = &wake {
                                handle.resume();
                            }
                        } else {
                            pending_text = Some(text);
                        }
                        continue;
                    }
                    CommandInput::Cancel => {
                        if let Some(handle) = &wake {
                            handle.resume();
                        }
                    }
                    CommandInput::Quit => {
                        println!("\nПока.");
                        break;
                    }
                }
                continue;
            }
            TurnOutcome::Completed => {}
        }

        if cfg.continuous_chat {
            // Let the output device drain the last TTS buffer before opening
            // the follow-up window. Without this the first syllable of the
            // next command can be mixed with JARVIS's own tail.
            tokio::time::sleep(std::time::Duration::from_millis(350)).await;
            if let Some(handle) = &wake {
                if handle.is_alive() {
                    handle.arm_followup();
                    println!("Слушаю... (без wake word, {} с)", cfg.wake_timeout_secs);
                    match wait_for_command(wake.as_ref(), "Тишина, возвращаюсь к wake word.")?
                    {
                        CommandInput::Text(text) => {
                            pending_text = Some(text);
                            continue;
                        }
                        CommandInput::Cancel => {
                            handle.resume();
                        }
                        CommandInput::Quit => {
                            println!("\nПока.");
                            break;
                        }
                    }
                } else {
                    handle.resume();
                }
            }
        } else if let Some(handle) = &wake {
            handle.resume();
        }
    }

    if let Some(mut handle) = wake.take() {
        handle.stop();
    }
    tts.finish();
    Ok(())
}

fn start_wake(cfg: &Config) -> Option<wake::WakeHandle> {
    match wake::WakeHandle::start(cfg) {
        Ok(handle) => Some(handle),
        Err(err) => {
            eprintln!("wake: не удалось запустить ({err}); остаётся Enter");
            None
        }
    }
}

enum Input {
    Enter,
    Wake,
    Command(String),
    Quit,
    WakeDead,
    Retry,
}

enum CommandInput {
    Text(String),
    Cancel,
    Quit,
}

enum BargeSignal {
    Wake,
    Command(String),
}

enum TurnOutcome {
    Completed,
    KeyboardInterrupt,
    BargeWake,
    BargeCommand(String),
}

fn wait_for_input(wake: Option<&wake::WakeHandle>, retry_after: Option<Instant>) -> Result<Input> {
    use crossterm::event::{self, Event, KeyCode, KeyEventKind};
    loop {
        if event::poll(std::time::Duration::from_millis(80))? {
            if let Event::Key(key) = event::read()? {
                if key.kind == KeyEventKind::Press {
                    match key.code {
                        KeyCode::Enter => return Ok(Input::Enter),
                        KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('Q') => {
                            return Ok(Input::Quit);
                        }
                        _ => {}
                    }
                }
            }
        }

        if let Some(handle) = wake {
            if let Some(event) = handle.try_recv() {
                match event {
                    wake::WakeEvent::Wake => return Ok(Input::Wake),
                    wake::WakeEvent::Command(text) => return Ok(Input::Command(text)),
                    wake::WakeEvent::Timeout => {}
                }
            }
            if !handle.is_alive() {
                return Ok(Input::WakeDead);
            }
        } else if retry_after.is_some_and(|deadline| Instant::now() >= deadline) {
            return Ok(Input::Retry);
        }
    }
}

fn wait_for_command(
    wake: Option<&wake::WakeHandle>,
    timeout_message: &str,
) -> Result<CommandInput> {
    use crossterm::event::{self, Event, KeyCode, KeyEventKind};
    let Some(handle) = wake else {
        return Ok(CommandInput::Cancel);
    };

    loop {
        if event::poll(std::time::Duration::ZERO)? {
            if let Event::Key(key) = event::read()? {
                if key.kind == KeyEventKind::Press {
                    match key.code {
                        KeyCode::Enter | KeyCode::Esc => {
                            println!("Отмена.");
                            return Ok(CommandInput::Cancel);
                        }
                        KeyCode::Char('q') | KeyCode::Char('Q') => {
                            return Ok(CommandInput::Quit);
                        }
                        _ => {}
                    }
                }
            }
        }

        match handle.recv_timeout(std::time::Duration::from_millis(80)) {
            Ok(wake::WakeEvent::Command(text)) => {
                return Ok(CommandInput::Text(text));
            }
            Ok(wake::WakeEvent::Timeout) => {
                println!("{timeout_message}");
                return Ok(CommandInput::Cancel);
            }
            Ok(wake::WakeEvent::Wake) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                return Ok(CommandInput::Cancel);
            }
        }

        if !handle.is_alive() {
            return Ok(CommandInput::Cancel);
        }
    }
}

fn is_stop_phrase(text: &str) -> bool {
    let normalized = text
        .to_lowercase()
        .replace('ё', "е")
        .chars()
        .map(|ch| if ch.is_alphanumeric() { ch } else { ' ' })
        .collect::<String>();
    let words = normalized.split_whitespace().collect::<Vec<_>>();
    let first = words.first().copied().unwrap_or("");
    matches!(
        first,
        "стоп"
            | "стой"
            | "хватит"
            | "замолчи"
            | "тихо"
            | "отмена"
            | "перестань"
            | "stop"
            | "shut"
            | "quiet"
            | "enough"
    )
}

fn manual_text(cfg: &Config, wav: &std::path::Path) -> Result<Option<String>> {
    println!("Говори... (Enter — стоп)");
    let stats = audio::record_to_wav(cfg, wav)?;

    if stats.rms < 0.0025 {
        println!(
            "Тишина в микрофоне: rms {:.4}, peak {:.4}, записано {:.1} с. Проверь кнопку mute и уровень {}.",
            stats.rms,
            stats.peak,
            stats.secs,
            audio::input_name(cfg)
        );
        return Ok(None);
    }

    if stats.gain > 1.3 {
        println!("Тихий микрофон — усиление x{:.1}", stats.gain);
    }

    let started = Instant::now();
    print!("Распознаю... ");
    std::io::stdout().flush()?;
    let text = stt::transcribe(cfg, wav)?;
    println!("{:.1} s", started.elapsed().as_secs_f32());

    if text.trim().is_empty() {
        println!("Не расслышал.");
        return Ok(None);
    }

    Ok(Some(text))
}

async fn run_voice_turn(
    client: &reqwest::Client,
    cfg: &Config,
    tts: &Tts,
    history: &mut Vec<Value>,
    text: &str,
    barge: Option<wake::BargeHandle>,
) -> TurnOutcome {
    println!("Ты: {text}");
    let turn_start = history.len();
    history.push(json!({"role": "user", "content": text}));

    let stop_handle = tts.handle();
    let stop_for_keys = stop_handle.clone();
    let interrupted = Arc::new(AtomicBool::new(false));
    let done = Arc::new(AtomicBool::new(false));
    let first_spoken: Arc<Mutex<Option<Instant>>> = Arc::new(Mutex::new(None));
    let limiter = Arc::new(Mutex::new(TtsLimiter::new()));

    let listener = {
        let interrupted = interrupted.clone();
        let done = done.clone();
        std::thread::spawn(move || {
            use crossterm::event::{self, Event, KeyCode, KeyEventKind};
            while !done.load(Ordering::Relaxed) {
                if let Ok(true) = event::poll(std::time::Duration::from_millis(80)) {
                    if let Ok(Event::Key(key)) = event::read() {
                        let stop =
                            matches!(key.code, KeyCode::Enter | KeyCode::Esc | KeyCode::Char(' '));
                        if key.kind == KeyEventKind::Press && stop {
                            interrupted.store(true, Ordering::SeqCst);
                            stop_for_keys.stop();
                            break;
                        }
                    }
                }
            }
        })
    };

    let barge_signal: Arc<Mutex<Option<BargeSignal>>> = Arc::new(Mutex::new(None));
    let barge_listener = if let Some(barge) = barge {
        let signal = barge_signal.clone();
        let interrupted = interrupted.clone();
        let done = done.clone();
        let stop = stop_handle.clone();
        Some(std::thread::spawn(move || {
            while !done.load(Ordering::Relaxed) {
                match barge.recv_timeout(std::time::Duration::from_millis(80)) {
                    Some(wake::WakeEvent::Wake) => {
                        if let Ok(mut slot) = signal.lock() {
                            *slot = Some(BargeSignal::Wake);
                        }
                        interrupted.store(true, Ordering::SeqCst);
                        stop.stop();
                        break;
                    }
                    Some(wake::WakeEvent::Command(text)) => {
                        if let Ok(mut slot) = signal.lock() {
                            *slot = Some(BargeSignal::Command(text));
                        }
                        interrupted.store(true, Ordering::SeqCst);
                        stop.stop();
                        break;
                    }
                    _ => {}
                }
            }
        }))
    } else {
        None
    };

    let started = Instant::now();
    let say_first = first_spoken.clone();
    let say_limiter = limiter.clone();
    let result = llm::run_turn(
        client,
        cfg,
        history,
        &|sentence| {
            if interrupted.load(Ordering::Relaxed) {
                return;
            }
            let allowed = say_limiter
                .lock()
                .map(|mut limiter| limiter.allow(sentence))
                .unwrap_or(true);
            if !allowed {
                return;
            }
            if let Ok(mut slot) = say_first.lock() {
                if slot.is_none() {
                    *slot = Some(Instant::now());
                }
            }
            tts.say(sentence);
        },
        &interrupted,
    )
    .await;

    tts.wait_idle();
    tts.reset();
    done.store(true, Ordering::Relaxed);
    let _ = listener.join();
    if let Some(listener) = barge_listener {
        let _ = listener.join();
    }
    // Drop the key press that interrupted playback, otherwise it would be
    // read as the "start recording" Enter on the next iteration.
    audio::drain_key_events();

    let barge_event = barge_signal
        .lock()
        .ok()
        .and_then(|mut signal| signal.take());

    if interrupted.load(Ordering::Relaxed) {
        // Keep the user's question: if they interrupt and then answer a
        // clarifying question ("Москва."), the model must still see what
        // was asked. Close the turn so the dialog stays user -> assistant.
        history.truncate(turn_start + 1);
        history.push(json!({
            "role": "assistant",
            "content": "[ответ прерван пользователем]"
        }));
        return match barge_event {
            Some(BargeSignal::Wake) => TurnOutcome::BargeWake,
            Some(BargeSignal::Command(text)) => TurnOutcome::BargeCommand(text),
            None => TurnOutcome::KeyboardInterrupt,
        };
    }

    match result {
        Ok(answer) => {
            let total = started.elapsed().as_secs_f32();
            let ttfa = first_spoken
                .lock()
                .ok()
                .and_then(|slot| *slot)
                .map(|at| (at - started).as_secs_f32())
                .unwrap_or(total);
            println!(
                "Джарвис (ttfa {:.1} s, всего {:.1} s): {answer}\n",
                ttfa, total
            );
        }
        Err(err) => {
            eprintln!("Ошибка модели: {err}\n");
            history.truncate(turn_start);
        }
    }

    TurnOutcome::Completed
}

/// Embedded at build time as a fallback; the live file `system_prompt.txt`
/// in the project root is read on every turn, so it can be edited while the
/// assistant is running, without recompiling.
const DEFAULT_SYSTEM_PROMPT: &str = include_str!("../system_prompt.txt");

fn system_message() -> Value {
    let now = chrono::Local::now();
    let stamp = now.format("%d.%m.%Y, %H:%M").to_string();
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("system_prompt.txt");
    let template =
        std::fs::read_to_string(&path).unwrap_or_else(|_| DEFAULT_SYSTEM_PROMPT.to_string());
    let prompt = template.replace("{now}", &stamp);
    json!({"role": "system", "content": prompt})
}

#[cfg(test)]
mod tests {
    use super::TtsLimiter;

    #[test]
    fn limiter_speaks_two_sentences() {
        let mut limiter = TtsLimiter::new();
        assert!(limiter.allow("Первое короткое предложение."));
        assert!(limiter.allow("Второе короткое предложение."));
        assert!(!limiter.allow("Третье предложение."));
    }
}
