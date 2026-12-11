mod aliases;
mod android_dj;
mod audio;
mod audio_output;
mod config;
mod llm;
mod mcp;
mod memory;
mod pc_control;
mod stt;
mod tools;
mod tts;
mod vision;
mod wake;
mod windows_media;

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
    let env_file = config::resolve_runtime_path(".env");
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
    cfg.publish();

    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(120))
        .build()?;

    if args.first().map(String::as_str) == Some("--config") {
        for line in cfg.config_report() {
            println!("{line}");
        }
        return Ok(());
    }

    memory::init_global(&cfg.db_path)?;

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

/// Speak at most the configured number of sentences / characters of each
/// answer. Detail requests get a larger spoken budget. The full text still goes
/// to the console; only the voice part is capped.
struct TtsLimiter {
    chars: usize,
    sentences: usize,
    max_chars: usize,
    max_sentences: usize,
    muted: bool,
}

impl TtsLimiter {
    fn new(max_sentences: usize, max_chars: usize) -> Self {
        TtsLimiter {
            chars: 0,
            sentences: 0,
            max_chars,
            max_sentences,
            muted: false,
        }
    }

    fn for_request(cfg: &Config, request: &str) -> Self {
        let (max_sentences, max_chars) =
            detail_limits(request, cfg.tts_max_sentences, cfg.tts_max_chars);
        Self::new(max_sentences, max_chars)
    }

    fn allow(&mut self, chunk: &str) -> bool {
        if self.muted {
            return false;
        }
        if self.sentences >= self.max_sentences || self.chars >= self.max_chars {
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

/// Raise the spoken budget for explicit detail requests, keeping a larger
/// configured limit if the user already set one.
fn detail_limits(request: &str, max_sentences: usize, max_chars: usize) -> (usize, usize) {
    let lower = request.to_lowercase().replace('ё', "е");
    const DETAIL_WORDS: &[&str] = &[
        "подробно",
        "подробнее",
        "полностью",
        "целиком",
        "детально",
        "перечисли",
    ];
    if DETAIL_WORDS.iter().any(|word| lower.contains(word)) {
        (max_sentences.max(8), max_chars.max(1_200))
    } else {
        (max_sentences, max_chars)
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
    let reminder_rx = spawn_reminder_loop();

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

            match wait_for_input(wake.as_ref(), retry, reminder_rx.as_ref())? {
                Input::Quit => {
                    println!("\nПока.");
                    break;
                }
                Input::Retry => continue,
                Input::Reminder(label) => {
                    println!("Напоминание: {label}");
                    if let Some(handle) = &wake {
                        handle.pause();
                    }
                    let _duck = acquire_duck_guard(cfg).await;
                    tts.say(&format!("Напоминание: {label}"));
                    tts.wait_idle();
                    tts.reset();
                    drop(_duck);
                    if let Some(handle) = &wake {
                        handle.resume();
                    }
                    continue;
                }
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
    Reminder(String),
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

fn wait_for_input(
    wake: Option<&wake::WakeHandle>,
    retry_after: Option<Instant>,
    reminders: Option<&std::sync::mpsc::Receiver<String>>,
) -> Result<Input> {
    use crossterm::event::{self, Event, KeyCode, KeyEventKind};
    loop {
        if let Some(rx) = reminders
            && let Ok(label) = rx.try_recv()
        {
            return Ok(Input::Reminder(label));
        }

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

    // Duck background playback while JARVIS runs this turn. The guard owns no
    // COM pointers; a dedicated MTA thread restores exact volumes on drop.
    let _duck = acquire_duck_guard(cfg).await;

    let _ = tts.take_first_audio();
    let utterance_generation = tts.generation();
    let stop_handle = tts.handle();
    let stop_for_keys = stop_handle.clone();
    let interrupted = Arc::new(AtomicBool::new(false));
    let done = Arc::new(AtomicBool::new(false));
    let first_spoken: Arc<Mutex<Option<Instant>>> = Arc::new(Mutex::new(None));
    let limiter = Arc::new(Mutex::new(TtsLimiter::for_request(cfg, text)));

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
                            stop_for_keys.interrupt();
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
                        stop.interrupt();
                        break;
                    }
                    Some(wake::WakeEvent::Command(text)) => {
                        if let Ok(mut slot) = signal.lock() {
                            *slot = Some(BargeSignal::Command(text));
                        }
                        interrupted.store(true, Ordering::SeqCst);
                        stop.interrupt();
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
            tts.say_with_generation(sentence, utterance_generation);
        },
        &interrupted,
    )
    .await;

    // On barge-in/keyboard stop, do not wait for queued synthesis to drain:
    // interrupt() invalidates the old generation and returns immediately.
    if interrupted.load(Ordering::Relaxed) {
        tts.interrupt();
    } else {
        tts.wait_idle();
        tts.reset();
    }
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
    let was_interrupted = interrupted.load(Ordering::Relaxed);

    let total = started.elapsed();
    let llm_ttft = first_spoken
        .lock()
        .ok()
        .and_then(|slot| *slot)
        .map(|at| at.saturating_duration_since(started))
        .unwrap_or(total);
    let tts_first = tts
        .take_first_audio()
        .map(|at| at.saturating_duration_since(started))
        .unwrap_or(total);
    println!(
        "[perf] llm_ttft={}ms tts_first={}ms total={}ms interrupted={}",
        llm_ttft.as_millis(),
        tts_first.as_millis(),
        total.as_millis(),
        was_interrupted
    );

    if was_interrupted {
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
            println!(
                "Джарвис (ttfa {:.1} s, всего {:.1} s): {answer}\n",
                llm_ttft.as_secs_f32(),
                total.as_secs_f32()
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
    let path = config::resolve_runtime_path("system_prompt.txt");
    let prompt =
        std::fs::read_to_string(&path).unwrap_or_else(|_| DEFAULT_SYSTEM_PROMPT.to_string());

    // Optional personal rules (local playlists, aliases, search habits) live
    // outside the repository and are appended as their own section.
    let context_path = config::resolve_runtime_path("user_context.txt");
    let context = std::fs::read_to_string(&context_path).unwrap_or_default();
    let mut prompt = with_user_context(prompt, &context);

    if let Some(section) = memory_prompt_section() {
        prompt.push_str("\n\n");
        prompt.push_str(&section);
    }

    let prompt = prompt.replace("{now}", &stamp);
    json!({"role": "system", "content": prompt})
}

fn with_user_context(mut prompt: String, context: &str) -> String {
    let context = context.trim_start_matches('\u{feff}').trim();
    if context.is_empty() {
        return prompt;
    }
    prompt.push_str("\n\n### ПОЛЬЗОВАТЕЛЬСКИЙ КОНТЕКСТ\n");
    prompt.push_str(context);
    prompt
}

async fn acquire_duck_guard(cfg: &Config) -> Option<windows_media::AudioDuckGuard> {
    if !cfg.audio_duck_enabled {
        return None;
    }
    let level = cfg.audio_duck_level;
    tokio::task::spawn_blocking(move || windows_media::AudioDuckGuard::acquire(level))
        .await
        .ok()
        .flatten()
}

/// Compact persisted-memory section for the system prompt.
fn memory_prompt_section() -> Option<String> {
    let store = memory::global()?;
    let items = store.list_memories(12).ok()?;
    if items.is_empty() {
        return None;
    }
    let mut section = String::from("### ПАМЯТЬ О ПОЛЬЗОВАТЕЛЕ\n");
    for item in items {
        let content = item.content.replace(['\n', '\r'], " ");
        let category = item.category.replace(['\n', '\r'], " ");
        section.push_str(&format!("- [{category}] {}\n", clip(&content, 200)));
    }
    Some(section.trim_end().to_string())
}

fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    format!("{}…", text.chars().take(max).collect::<String>())
}

/// Voice-mode only: poll due reminders and send their labels to the main loop.
fn spawn_reminder_loop() -> Option<std::sync::mpsc::Receiver<String>> {
    let store = memory::global()?.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(std::time::Duration::from_secs(1));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticker.tick().await;
            let now = chrono::Local::now().timestamp();
            match store.due_reminders(now) {
                Ok(reminders) => {
                    for reminder in reminders {
                        let _ = tx.send(reminder.label);
                    }
                }
                Err(err) => eprintln!("timers: {err}"),
            }
        }
    });
    Some(rx)
}

#[cfg(test)]
mod tests {
    use super::{TtsLimiter, detail_limits, with_user_context};

    #[test]
    fn limiter_uses_configured_limits() {
        let mut limiter = TtsLimiter::new(2, 300);
        assert!(limiter.allow("Первое короткое предложение."));
        assert!(limiter.allow("Второе короткое предложение."));
        assert!(!limiter.allow("Третье предложение."));
    }

    #[test]
    fn detail_request_expands_spoken_budget() {
        assert_eq!(detail_limits("расскажи подробно", 2, 300), (8, 1_200));
        assert_eq!(detail_limits("ПЕРЕЧИСЛИ всё", 2, 300), (8, 1_200));
        assert_eq!(detail_limits("какая погода", 2, 300), (2, 300));
        assert_eq!(detail_limits("подробно", 10, 2_000), (10, 2_000));

        let mut limiter = TtsLimiter::new(8, 1_200);
        for sentence in ["Раз.", "Два.", "Три.", "Четыре."] {
            assert!(limiter.allow(sentence));
        }
    }

    #[test]
    fn appends_optional_user_context() {
        let prompt = with_user_context("base".to_string(), "  мои правила  ");
        assert!(prompt.starts_with("base\n\n### ПОЛЬЗОВАТЕЛЬСКИЙ КОНТЕКСТ\n"));
        assert!(prompt.ends_with("мои правила"));

        assert_eq!(with_user_context("base".to_string(), "  \n"), "base");
    }
}
