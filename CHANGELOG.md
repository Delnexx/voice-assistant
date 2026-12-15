# Changelog

All notable changes to JARVIS are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/) once releases are tagged.

## [Unreleased]

### Added

- MIT license, contribution/security/privacy documents, issue templates, and
  GitHub release workflow producing Windows NSIS/MSI installers and a portable
  zip.
- Strict Content Security Policy for the Tauri webview; `clippy` now runs in CI.
- Language matrix, bootstrap, benchmark, and launch documentation under `docs/`.

## [0.1.0] - 2026-12-15

Initial open-source snapshot.

### Highlights

- Always-on voice loop: cpal capture, WebRTC VAD, complete-utterance GigaAM-v4
  STT with optional Qwen3-ASR/Parakeet engines, wake/filler/stop matching,
  continuous chat window, and classic/live barge-in with AEC3 + WASAPI loopback.
- Streaming OpenAI-compatible LLM client with tool calls, DSML fallback,
  reasoning deltas, five-round tool loop, and vision endpoint support.
- Sentence-by-sentence TTS with Supertonic 3 / Silero / Piper workers, bounded
  prefetch, generation-based cancellation, and English/Russian voice support.
- Windows PC control: app discovery, window management and tiling, clipboard,
  system info, screen capture, WASAPI ducking, SMTC media control, audio output
  routing, bundled Spotify CLI + MCP server, and Spotify AI DJ over ADB.
- Built-in tools for web search (Wigolo/Tavily/Bright Data/DuckDuckGo/Bing/
  Wikipedia/GitHub), pages, weather, files, shell, reminders, notes, and memory.
- MCP client with `mcp.json` configuration, bundled Spotify MCP, and in-app MCP
  catalog search/add.
- Tauri v2 desktop shell with island + main window, tray, global hotkey, chat
  history, six-tab settings, DPAPI secret storage, English (default) and Russian
  UI/assistant languages.
- 226 unit tests and `scripts/agent-check.ps1` local gate.
