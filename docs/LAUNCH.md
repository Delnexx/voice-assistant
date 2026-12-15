# Launch and showcase checklist

Most items here need a human: recording, screenshots, and posting. This file
is the script and checklist so the work is repeatable.

## Before announcing

- [ ] `LICENSE` visible on GitHub and detected as MIT.
- [ ] Create tag `v0.1.0`; verify the Release workflow publishes NSIS installer,
      MSI, and portable zip.
- [ ] Test the published installer on a clean Windows 11 profile (SmartScreen
      warning is expected until code signing is added).
- [ ] Fill GitHub repository description and topics: `ai-assistant`,
      `voice-assistant`, `windows`, `rust`, `tauri`, `local-first`, `mcp`,
      `speech-to-text`, `text-to-speech`, `russian`, `english`.
- [ ] Add a social preview image (1280x640) and pin the release.
- [ ] Enable Discussions if you want community Q&A.
- [ ] Check that a clean clone shows no secrets: `git status`, `git ls-files`.
- [ ] Known limitations are stated honestly: Windows 11 only, first-run asset
      setup is manual for some engines (see `docs/BOOTSTRAP.md`), UI language
      packs are en/ru today (see `docs/LANGUAGES.md`), `run_command` is not a
      sandbox.

## Screenshots to capture

1. Main window in English with the orb idle and an empty chat (quick prompts).
2. Dialogue with a streamed answer, reasoning block, and source cards.
3. Settings -> Models bento layout.
4. Settings -> Sound & Speech with the microphone level meter.
5. Floating island while speaking.
6. Chat history drawer with exported Markdown (no personal data).
7. Russian UI variant for comparison.
8. Terminal `--config` output (verify keys are masked).

Store under `docs/img/` with stable names and reference them from README.

## Two-minute demo video script

| Time | Scene | What to show |
| --- | --- | --- |
| 0:00-0:15 | Cold open | Windows desktop, island pill, "Jarvis, what's on my screen?" spoken answer with screen vision. |
| 0:15-0:40 | Voice loop | Wake word, continuous follow-up without wake word, live barge-in "стоп" / "stop" during playback. |
| 0:40-1:00 | PC control | Open app by Russian/English alias, tile two windows on a monitor, switch audio output, volume change. |
| 1:00-1:25 | Tools + MCP | Web search with live source cards, weather, clipboard, reminder firing, MCP catalog add. |
| 1:25-1:45 | Music | Spotify universal resolver ("put on ..."), verified playback, play_set mix, queue. |
| 1:45-2:00 | Extensibility | Settings overview (providers, languages, services), `--ask` one-shot, local models note. |

Keep the video silent or use neutral music; add English subtitles. Show real
latency, do not cut out failures silently.

## Announcement drafts

### English (GitHub / r/LocalLLaMA / Show HN)

> **JARVIS - open-source, local-first voice assistant for Windows (Rust + Tauri)**
>
> I built a Windows-first voice assistant in Rust: always-on VAD, wake words,
> complete-utterance STT (GigaAM-v4, Parakeet, Qwen3-ASR, or API), AEC3 with
> WASAPI loopback for barge-in, sentence-streamed TTS (Supertonic 3, Silero,
> Piper, or API), and a streaming OpenAI-compatible LLM loop with built-in
> tools and MCP. It goes deeper on Windows than most assistants: window
> tiling, audio device routing, WASAPI ducking, SMTC media control, clipboard,
> screen vision, plus a bundled Spotify CLI/MCP and desktop UI with English
> (default) and Russian.
>
> MIT licensed, no telemetry. Windows 11 only for now; some local engines need
> a manual first-run setup (see docs/BOOTSTRAP.md). Feedback and contributions
> welcome.

### Russian (Habr / vc.ru / Telegram)

> **JARVIS - открытый локальный голосовой ассистент для Windows на Rust**
>
> Сделал голосового ассистента, который живёт на вашем ПК: VAD и wake-слова,
> распознавание речи (GigaAM-v4, Parakeet, Qwen3-ASR или API), AEC3 через
> WASAPI loopback и перебивание речи, пофразовый TTS (Supertonic 3, Silero,
> Piper или API), стриминговый LLM-цикл с инструментами и MCP. Глубокая
> интеграция с Windows: управление окнами и мониторами, маршрутизация звука,
> приглушение других приложений во время распознавания, SMTC, буфер обмена,
> зрение экрана, Spotify CLI/MCP. Интерфейс на английском (по умолчанию) и
> русском.
>
> Лицензия MIT, телеметрии нет. Пока только Windows 11; часть локальных
> движков требует ручной первичной установки (см. docs/BOOTSTRAP.md).
> Буду рад багам, идеям и PR.

## Posting checklist

- [ ] GitHub Release with binaries attached.
- [ ] README top has one-line pitch, screenshot/GIF, install link, feature
      bullets, honest limitations, license badge.
- [ ] r/LocalLLaMA, r/selfhosted, Hacker News (Show HN), Habr, vc.ru, relevant
      Telegram/Discord communities - one place per day, answer questions.
- [ ] Track feedback in GitHub Issues using the templates.
