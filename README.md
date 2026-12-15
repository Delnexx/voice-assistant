# JARVIS

[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](LICENSE)

A local-first, voice-first Windows 11 assistant written in Rust. JARVIS listens
for a wake phrase, transcribes complete speech segments, streams answers from
any OpenAI-compatible chat endpoint, executes tools and MCP calls, and speaks
the reply sentence by sentence. Desktop control is native Windows; Python is
used only by the optional Supertonic and Silero TTS workers.

English (American) is the default UI and assistant language; Russian is also
supported. See [docs/LANGUAGES.md](docs/LANGUAGES.md) for the language/engine
matrix, [docs/BOOTSTRAP.md](docs/BOOTSTRAP.md) for first-run runtime assets,
and [CHANGELOG.md](CHANGELOG.md) for release history.

---

## 1. Overview & Architecture

JARVIS is a Tokio application with three kinds of execution contexts:

- **Async core** — HTTP streaming, LLM turns, tool dispatch, MCP lifecycle.
- **Audio threads** - cpal capture, sonora AEC3/NS with WASAPI loopback, WebRTC
  VAD segmentation, STT worker, TTS synthesis, TTS playback.
- **Blocking helpers** — Win32 window/registry/clipboard access, GDI screen
  capture, `sysinfo`, SoundVolumeView, and WASAPI ducking run through
  `spawn_blocking` or dedicated OS threads.

### Pipeline

```text
 microphone
     |
     v   cpal: default input or JARVIS_INPUT_DEVICE
 +--------------------------------------+
 | mono downmix                         |
 | anti-aliased resampler -> 16 kHz PCM |  Butterworth LPF at 7.2 kHz
 +--------------------------------------+
     |
     v
 WebRTC VAD: 20 ms frames, 300 ms preroll, 200 ms min speech, 15 s max segment
     |
     v   complete utterance only; no partial/streaming STT
 STT worker (dedicated thread): GigaAM-v4 e2e RNN-T CLI -> optional Qwen3-ASR fallback
     |
     v
 wake/command matcher: wake phrase, stop phrases, filler rejection
     |
     v
 OpenAI-compatible streaming LLM (SSE)
     |   up to 5 LLM rounds; final round forbids tool calls
     +--> built-in tools
     +--> MCP servers over stdio
     |
     v
 sentence splitter -> TTS: Supertonic 3 -> Silero -> Piper
     |
     v
 rodio playback -> WASAPI
     |
     +--> AudioDuckGuard: lower other active sessions, restore exact volumes on drop
```

### Design invariants

| Area | Behavior |
| --- | --- |
| Capture | cpal stream stays open; mono downmix then anti-aliased resampling to 16 kHz. |
| Wake | Only complete VAD segments reach STT; wake phrases are matched from text, not an acoustic model. |
| STT | GigaAM-v4 through `tools/audio-cpp/audiocpp_cli.exe`; Qwen3-ASR via `sherpa-onnx` is a fallback and can be compiled out. |
| LLM | SSE streaming, at most 5 LLM rounds with the final round forbidding tool calls, duplicate tool calls suppressed, history compacted to 24 dialogue messages plus a tool summary. |
| Streaming quirks | DeepSeek DSML tool calls returned as plain text are parsed and stripped before TTS. |
| TTS | Synthesis and playback are separate threads with a bounded look-ahead queue (8); sentence N+1 is synthesized while sentence N plays. |
| Barge-in | A generation counter invalidates queued and in-flight TTS; playback stops without waiting for synthesis to drain. |
| Windows calls | Win32, registry, clipboard, screen capture, `sysinfo`, and SoundVolumeView work runs off async workers. |
| Console windows | Background helpers are spawned with `CREATE_NO_WINDOW`; GUI apps stay visible. |

Key crates: `tokio`, `reqwest`, `cpal`, `sonora` (WebRTC AEC3/NS), `webrtc-vad`,
`rodio`, `rusqlite`, `rmcp`, `windows`/`windows-sys`, `arboard`, `sysinfo`,
optional `sherpa-onnx`, and the optional `tauri` desktop shell.

---

## 2. Capabilities

### Voice loop

- **Wake word** — configurable phrases (`WAKE_WORDS`), matched after
  transliteration, optional leading fillers, and one-edit tolerance for words
  longer than three characters. Cyrillic and Latin spellings of the same phrase
  match the same configured word.
- **Complete-utterance STT** — the wake listener cuts speech on VAD silence and
  transcribes the whole segment. There is no partial recognition.
- **Continuous chat** — after a spoken voice answer, a follow-up window opens
  without the wake word for `WAKE_TIMEOUT_SECS`; silence returns to wake-word
  listening.
- **Barge-in** - `VOICE_BARGE_MODE=classic` (default) interrupts only on the
  wake phrase, an explicit stop phrase, or `Space`/`Esc`; AEC still cleans the
  mic while listening, so speaker playback does not self-trigger. In `live`
  mode, `AEC_ENABLED` plus a healthy WASAPI loopback also allows natural
  mid-sentence interruptions: after `BARGE_WARMUP_MS` (AEC3 convergence) and
  `BARGE_SPEECH_TRIGGER_MS` of post-AEC speech, TTS stops and the same
  segmenter keeps collecting the full phrase. A loopback device error or
  output-device switch immediately falls back to classic gating, then reopens
  loopback with a 0.5-2 s backoff. If the selected microphone is itself a
  render loopback (`CABLE Output` paired with `CABLE Input`, Stereo Mix, or a
  device exposing a Loopback endpoint), live barge-in stays in classic mode so
  JARVIS cannot answer its own TTS. A short post-reply echo guard ignores
  trailing speaker reverb, and `BARGE_IN_MIN_RMS` raises the RMS gate while
  JARVIS is speaking.
- **Keyboard controls** — `Enter` arms the command listening window without the
  wake word, `M` toggles mute, `Space`/`Esc` interrupts speech, and `Q` quits.
  The wake word and barge-in phrases remain available while unmuted.
- **Spoken budget** — voice output is capped by `TTS_MAX_SENTENCES` and
  `TTS_MAX_CHARS`; explicit detail requests raise the budget to at least 8
  sentences / 1,200 characters. The console always receives the full text.
- **Latency profile** — every turn emits a one-line `[HH:MM:SS.mmm] [perf]`
  breakdown: VAD speech/tail, STT engine and transcription time, alias cleanup,
  duck/prompt setup, per-round LLM TTFT and first-sentence latency, per-tool
  durations (including `see_screen` capture vs vision HTTP), TTS synthesis and
  playback lag, `voice_e2e_ms`, and total turn time. `JARVIS_DEBUG=1` adds
  verbose timestamped VAD/STT/LLM/tool/TTS/MCP diagnostics.

### LLM, tools, and vision

- Any OpenAI-compatible chat endpoint: OpenCode, OpenAI, DeepSeek, OpenRouter,
  Ollama, LM Studio, and similar. `LLM_URL` takes precedence over
  `OPENCODE_BASE_URL`; `LLM_API_KEY` may be empty for local endpoints.
- **Auto-detected provider keys and model lists:** keys saved in Settings →
  `API-ключи` (DPAPI) and provider-specific environment variables (`OPENCODE_API_KEY`,
  `OPENAI_API_KEY`, `OPENROUTER_API_KEY`, `GROQ_API_KEY`, `DEEPSEEK_API_KEY`,
  `GEMINI_API_KEY`/`GOOGLE_API_KEY`, `ANTHROPIC_API_KEY`, `CUSTOM_LLM_API_KEY`)
  are discovered automatically. Settings → `Модели` queries every provider with
  a usable key concurrently (`/models`, Gemini native models API, Anthropic
  paginated `/v1/models`) and shows clickable lists with key source, search and
  refresh; clicking a model saves provider/model/base URL immediately. Auth
  errors never expose provider response bodies or key fragments.
- Streaming SSE with tool calls, a five-round LLM loop, duplicate-call
  suppression, and a final `tool_choice: none` round so every turn ends with an
  answer.
- Optional separate vision endpoint (`VISION_URL`, `VISION_MODEL`,
  `VISION_API_KEY`). `see_screen` captures the active window or primary screen
  at native resolution, encodes JPEG at quality 80, and sends it as a base64
  data URL. Chat attachments can include text files and images (button `+` or
  `Ctrl+V`); images are analysed through the same vision endpoint before the
  main tool loop.
- **Languages:** `Settings -> Language` switches the entire UI and assistant
  between English (American) (default, `en-US`) and Russian (`ru-RU`). The
  picker is a searchable, collapsible list grouped by region; adding another
  locale means adding it to `ui/src/lib/i18n.tsx` and providing its prompt.
  The choice is stored as `language` in `data/settings.json` (env fallback
  `JARVIS_LANGUAGE`).
- Live system prompt: the selected language's prompt (`system_prompt_en.txt`
  for English, `system_prompt.txt` for Russian) is re-read on every turn; the
  compiled-in copy is only a fallback. `{now}` is replaced with local time.
  Settings → `Models` → `Personality` can append a personality preset (concise,
  JARVIS-style, friendly), a custom prompt block, and a voice-conciseness
  instruction that also tightens the spoken sentence/character budget.
- Services toggles gate built-in tools at runtime: screen vision, long-term
  memory (with view/clear UI), web search/weather, clipboard access,
  timers/reminders/media controls, and shell commands (`safe` blocklist mode or
  `confirm` mode with an in-app confirmation dialog).
- **Wigolo web search** (`KnockOutEZ/wigolo`, local-first, no API keys): in
  `auto` mode JARVIS calls a running loopback Wigolo daemon (`WIGOLO_URL`) or
  the local/npx-cached `wigolo` CLI (`WIGOLO_BIN` override, fallback
  `npx -y wigolo@0.4.0`) before Tavily/Bright Data/DuckDuckGo. Loopback daemon
  probes are capped at 200 ms so a dead port never stalls search. Search
  results are normalized to `N. Title - URL` with snippets; source extraction
  accepts ASCII/Unicode dashes so results from every provider are shown.
  Direct-engine fallback races DuckDuckGo and Bing instead of waiting on both
  and Wikipedia keeps strict relevance filtering. Only one successful
  `web_search` result set is used per turn; a repeated search call is skipped
  with a reminder to answer from the data already found. Live search tests:
  `cargo test --release wigolo_http_search_parses_daemon_response` and the
  ignored live checks `cargo test --release wigolo_cli_live_search_smoke -- --ignored`.
- **GitHub-aware research:** for version/changelog/release/fork/GitHub queries
  `web_search` searches GitHub repositories alongside Wigolo with short
  parallel deadlines (5 s GitHub + 7 s Wigolo instead of 8 s + 12 s
  sequentially), using the model's query plus the original user request so
  project names like "widget"/"виджет" are preserved, fetches the matching release
  notes (`GITHUB_TOKEN`/`GH_TOKEN` optional for higher rate limits), and
  returns the official release body first. Failed GitHub lookups are not
  retried a second time in the same search.
  Search snippets include provider publication dates when available and the
  prompt instructs the model to prefer the newest/authoritative source instead
  of citing a stale version as the latest. Ignored live check:
  `cargo test --release github_search_live_smoke -- --ignored`.
- **Streaming UI + reasoning:** raw model deltas (`AssistantDelta`), model
  reasoning/thinking deltas (`AssistantReasoningDelta` from OpenAI-compatible
  `reasoning_content`/`reasoning`/`thinking` or Anthropic thinking blocks) and
  explicit phase events (`Status`: thinking, searching, reading a page,
  analyzing sources, generating an answer, running a scenario) are streamed to
  the UI immediately. Every assistant answer with reasoning shows a
  collapsible «Размышления» block (persisted in chat history); tool/search
  steps are recorded for every tool, not just web search. The dialogue shows
  the active phase and tool summary, renders the answer token-by-token while
  TTS is still working, shows source cards with snippets under the final
  answer, and appends clear system error bubbles when a turn fails. Every
  assistant answer stores LLM-only stage timings in chat history and shows a
  «Тайминги модели» panel: each LLM round lists wait/TTFT, generation time,
  total round time, first-sentence latency and durations of tools requested in
  that round; STT and TTS timings are intentionally excluded from chat. The
  live elapsed counter is shown only during the thinking phase, not while
  speaking. STT/TTS diagnostics can be enabled separately in Settings →
  `Система и ПК` → `Логи STT и TTS` (or `JARVIS_LOG_STT`/`JARVIS_LOG_TTS`) and
  are written to `data/logs/stt.log` and `data/logs/tts.log`. Replacing a
  stalled turn no longer adds an empty «Ответ прерван.» bubble.
- Voice scenarios stored in settings run directly before the LLM: a trigger
  phrase executes an ordered chain of actions (open app/site, set volume,
  switch output device, close/minimize windows, run command).
- Chat history is saved to `data/chat_history.json` as sessions; the dialogue
  history drawer can load, delete, start a new chat, and export Markdown to
  `data/exports/`.

### Windows media and Spotify

- **WASAPI ducking** — `AudioDuckGuard` lowers every active render session
  except JARVIS's own only while the STT worker is transcribing a closed voice
  segment, then restores the exact original volumes. LLM thinking, tool calls,
  TTS playback and reminders leave other media at full volume. Controlled by
  `AUDIO_DUCK_ENABLED` and `AUDIO_DUCK_LEVEL`.
- **SMTC media control** — read the current track and control play/pause,
  next/previous through the Windows Global System Media Transport Controls API.
- **Spotify CLI + universal resolver** — the OAuth CLI is bundled in the
  project as `spotify_cli/spotify.mjs` (legacy `~/.spotify-cli/spotify.mjs` is
  kept only as a fallback; `SPOTIFY_CLI_JS` overrides both), while OAuth tokens
  and runtime `clientId` live in `%APPDATA%\spotify-cli`. The bundled MCP server
  calls the Spotify Web API directly for search/playback. JARVIS runs the CLI
  with Node directly (works without `~/.spotify-cli` on `PATH`) so titles never
  pass through `cmd.exe` quoting. Settings -> `API-ключи` -> `Spotify CLI` can
  save the Spotify Developer app Client ID to `.env` (`SPOTIFY_CLIENT_ID`) and
  to `%APPDATA%\spotify-cli\config.json`, and launch the browser OAuth login
  (`login --client-id ...`) that writes a fresh token with all required scopes.
  - `play_music` / `mcp__spotify__play` is universal for any `Включи <X>`:
    library/Liked Songs/recently-played/user-playlists/local-files priority
    first, then track search (`type=track`, `market=from_token`, filtered
    matches sorted by Spotify `popularity`), then artist/album
    (`type=artist,album`), then playlist only when the user explicitly says
    «плейлист»/«playlist» or nothing else matched.
  - Search queries always carry `market=from_token`; older tokens without the
    `user-read-private` scope fall back to the user's market (`SPOTIFY_MARKET`
    or locale/profile) instead of dropping the `market` parameter.
  - Artist hints are parsed generically: «X — это Y», «трек X артиста Y»,
    `X by Y`, `query` + `artist` args or the original user phrase produce
    `track:X artist:Y` and a transliterated plain-query fallback; per-word
    searches handle Cyrillic queries whose full phrase returns noise.
  - **Auto library discovery:** on MCP start the server pulls user playlists
    (paginated, cache 2 min) and their tracks, normalizes `spotify:local:` URIs
    (including empty artist/album metadata), and reads the Spotify Desktop
    `local-files.bnk` index to expose the built-in «Local Files» playlist and
    its tracks even without playlist API scopes. Filename metadata is used as
    an alias when tags are missing/odd. Recent playback also comes from the CLI
    `recent.json`; Liked Songs/recently-played/private playlists need the saved
    token scopes `user-library-read`, `user-read-recently-played`,
    `playlist-read-private`/`playlist-read-collaborative` (re-run
    `sp login --client-id <ID>` once to grant them and `user-read-private`).
    Local files inside a real Spotify playlist play through the playlist
    context/offset; built-in pseudo-playlist Local Files tracks are recognized
    and listed, and a direct playback attempt reports honestly that Web API
    cannot start local-only files outside a playlist.
  - **Verified playback & autoplay:** after every play request the server polls
    `/me/player` until the expected track/album/artist/playlist is actually
    playing; otherwise the tool returns an explicit error with what is really
    playing (so the model cannot claim a false success). Single tracks play in
    album context with an offset (playlist context for playlist/local tracks),
    so Spotify continues automatically after the song ends instead of pausing.
  - **Autoplay after a generated set:** `play_set` writes the shuffled tracks
    into a private `JARVIS Mix` playlist (reused/updated on every request) and
    plays it as a playlist context, so Spotify keeps going with autoplay/radio
    after the last track instead of stopping at the end of a URI list. This
    needs the `playlist-modify-private` scope (re-run `Войти через Spotify` /
    `Войти заново` in Settings once); without it the CLI falls back to the old
    explicit-URI playback.
  - `play_playlist` is for explicit playlists/local context; if the model routes
    a bare title there, the built-in tool delegates to the same universal
    resolver. `play_set` validates candidate tracks and supports artist sets,
    mood briefs, queue-only planning, and era filters. When one or more artists
    are named, it builds the set strictly from those artists' catalogs
    (`mode=artist`, `artists=[...]`), balances the mix across them, drops
    lookalike/unrelated artists, and ignores LLM candidate tracks; mood sets
    verify that an `Artist - Title` candidate keeps the named artist.
- **Spotify AI DJ over ADB** — `spotify_ai_dj_prompt` drives the real Spotify
  Android client in an emulator/device via `adb` + UIAutomator, because DJ text
  prompts are client-only. It falls back to the Spotify CLI for prompt requests
  when ADB is unavailable. `play_on_pc` transfers playback back to the desktop.
- **Audio routing and volume** — `audio_output` uses SoundVolumeView to list
  render devices, set the default for the whole system or a specific process,
  and read or change output volume. Assistant speech volume is separate
  (`TTS_VOLUME`, or `audio_output` with `target=jarvis`), while Spotify volume
  goes through `spotify_control`. Russian device words (`колонки`, `динамики`,
  `наушники`, `гарнитура`, `уши`) map to Windows `Speakers`/`Headphones`
  keywords on the first attempt. If several same-class devices match, set
  `AUDIO_DEVICE_SPEAKERS` or `AUDIO_DEVICE_HEADPHONES` to ordered
  comma/semicolon hints such as `BrandA,Realtek`. A successful switch rebuilds
  the TTS rodio sink and WASAPI loopback automatically.

### Windows PC control

- **`open_app`** — configured aliases in `apps.json` and `pc_map.json` have
  priority, then Windows `App Paths` registry entries (HKLM and HKCU), then
  Start Menu `.lnk` shortcuts. Russian STT names are transliterated and mapped
  (`блокнот` -> `notepad`, `хром` -> `chrome`, `телега` -> `telegram`, and
  similar), and discovery is cached for 120 seconds. An empty name or `list`
  returns available apps.
- **`window_control`** - `active`, `list`, `list_monitors`,
  `focus`, `minimize`, `minimize_all`, `maximize`, `restore`, `close`,
  `move_to_monitor`, and `tile`/`snap` by title or process substring.
  Windows carry a monitor index and measured bounds; DPI/DWM-aware tiling
  supports `full`, halves, and quarters on any monitor. Visible secondary
  windows of the same process are minimized/closed together when appropriate.
  `close` posts `WM_CLOSE` and is only used on an explicit user request.
- **`pc_map`** - fast local map: environment passport, live windows with
  monitor index, monitors, installed apps, configured folders, and personal
  macros. `action=rescan` regenerates `pc_map.json`; the file is also
  auto-generated on first startup when missing.
- **`clipboard`** — read or write text through `arboard`.
- **`system_info`** — CPU usage and core count, RAM used/total, free/total
  space per volume, and top-5 processes by memory and CPU through `sysinfo`.
  `focus=disks` skips process enumeration and CPU sampling sleep.

### Memory, notes, and reminders

- SQLite database at `JARVIS_DB_PATH` (default `data/jarvis.db`) with WAL and a
  5-second busy timeout.
- Tables: `memories`, `notes`, `reminders`.
- The 12 most recent memories are injected into the system prompt each turn.
- Voice mode polls due reminders once per second; due reminders are claimed
  atomically so they fire exactly once. Reminders are spoken while the wake
  listener is paused (audio ducking stays scoped to STT only).

### Web, files, and shell

- `web_search` - optional Tavily search (5 s timeout, 6 results) when
  `TAVILY_API_KEY` is set, then Bright Data SERP (5 s timeout, cooldown on
  auth/server errors), then DuckDuckGo and Bing in parallel, Google News for
  news queries (2 s), and Wikipedia for encyclopedic queries (2 s). GitHub and
  Wigolo run concurrently in auto/wigolo modes. Results are cached for
  5 minutes; Tavily and Bright Data return up to six entries, fallback lists
  are capped at five. Search keys can be entered in **Settings -> API keys**;
  they are stored locally with Windows DPAPI and override `.env` values.
- Independent read/open tool calls requested in one LLM round (`open_url`,
  `fetch_page`, `get_weather`, `get_time`, `system_info`, `read_file`,
  `list_dir`) execute concurrently while stateful tools stay sequential.
  `open_url` probes every HTTP/HTTPS URL before launching the browser: 404/410
  and 5xx responses return an error without opening a tab, auth/rate-limit
  responses open with a warning, and network failures are reported instead of
  claiming success. Verification applies to all sites, not only GitHub.
- `fetch_page` — HTTP/HTTPS only, 10 s timeout, 512 KiB download cap, strips
  scripts/styles/comments, returns up to ~6,000 characters.
- `get_weather` — Open-Meteo geocoding and current conditions; `get_time` —
  local date/time.
- File tools are confined to `JARVIS_TOOL_ROOT` (default `%USERPROFILE%`):
  `read_file` returns up to 20,000 characters, `write_file` is capped at
  100 KB, and `list_dir` lists only inside the root.
- `run_command` defaults to PowerShell (`powershell.exe -NoProfile
  -NonInteractive -EncodedCommand`, UTF-16LE) with `shell=cmd` available for
  batch syntax. Commands have a 30 s timeout and a small dangerous-command
  block list. `-NoExit` is rejected. `open_url` accepts only HTTP/HTTPS.

### MCP

- `rmcp` client with stdio child-process transport.
- Servers are loaded from `mcp.json` when MCP initializes: the voice loop,
  `--ask`, or `--wav`. `servers` and `mcpServers` are both accepted.
- Tools are exposed as `mcp__<server>__<tool>` (sanitized, truncated to 64
  characters, collision suffix `_2`, `_3`, ...). Output is capped at 20,000
  characters.
- Per-server fields: `command`, `args`, `env` (`${VAR}` expansion),
  `startupTimeoutSecs` (default 45), `callTimeoutSecs` (default 30),
  `allowedTools`, and `disabled`.
- Startup diagnostics go to stderr: `MCP <name>: N tools` on success,
  `MCP <name>: <error>` on failure.
- **Bundled Spotify CLI MCP server** — `mcp_spotify.mjs` is a zero-dependency
  Node.js stdio server integrating the bundled `spotify_cli/spotify.mjs` token
  store with the Spotify Web API (no Developer app secrets needed beyond the
  existing Developer app Client ID / saved OAuth token). It exposes `status`,
  `search`, `play`, `control`, `queue`,
  `playlists`, `playlist`, `devices`, and `whoami` as `mcp__spotify__*` tools.
  Point `mcp.json` at it (`"command": "node"`,
  `"args": ["C:/path/to/jarvis-rs/mcp_spotify.mjs"]`); startup stderr then
  prints `MCP spotify: 9 tools`. The bundled CLI script is preferred;
  `SPOTIFY_CLI_JS` overrides the CLI script path and `SPOTIFY_MARKET`
  optionally sets the fallback market code.
  `node mcp_spotify.mjs --self-test` runs the offline parser/ranker tests
  (Cyrillic, Latin, artist-hint, library-priority, local-file URI/bnk parsing,
  playback matchers, step fallbacks, market and popularity cases);
  `--test-pick "<track or artist>"` probes live selection without changing
  playback.
- **Adding MCP servers in Settings → Services:** the MCP section supports
  `Добавить локально` (name, command, args, env written atomically to
  `mcp.json`), deleting servers, toggling them, and searching a built-in
  catalog (`search_mcp_catalog`, GitHub API + README install-config extraction
  for JSON/`npx`/`uvx`/`docker run` snippets). Search results open in a separate
  modal window with category, stars, install command/note and link to
  mcpservers.org. Entries with a ready command are added directly; entries
  without a command or with environment variables open the editable form inside
  the modal so tokens can be filled before saving. The modal stays open after
  adding and marks added servers with a green «Добавлено» button. The connected
  servers list is shown separately below the search bar. Ignored live check:
  `cargo test --release mcp_catalog_search_live_smoke -- --ignored`.

### Personal overrides

The repository keeps personal data out of source:

| File | Purpose |
| --- | --- |
| `aliases.json` | Gitignored. ASR regex replacements and local playlist aliases. Loaded once; missing or invalid files disable the overrides. |
| `user_context.txt` | Gitignored. Free-form personal instructions appended to the system prompt on every turn. |
| `pc_map.json` | Gitignored. Personal PC map: folders, app aliases, playlists, macros, and notes. |
| `.env` | Gitignored. Local configuration and keys. |
| `mcp.json` | Gitignored. Local MCP server configuration. |

`system_prompt.txt` is tracked and can be edited while JARVIS runs.
`apps.json` is a tracked alias template and can be replaced locally.
`pc_map.json` is auto-generated on first startup when missing and can be
refreshed with `pc_map(action="rescan")`; `pc_map.example.json` is the template.

### Built-in tool reference

| Tool | Purpose |
| --- | --- |
| `web_search` | Fresh web/news results with provider fallbacks, cache, automatic GitHub release lookup, and up to two targeted searches per turn. |
| `fetch_page` | Full readable page text for a URL. |
| `get_weather` | Current weather for a city via Open-Meteo. |
| `get_time` | Current local date and time. |
| `open_app` | Launch an app/URI/URL with registry and Start Menu discovery; optional `monitor` waits for the window, moves it and focuses it. |
| `window_control` | Inspect, focus, minimize, minimize all, maximize, restore, close, list monitors, or move windows to a monitor. Queries match title, process, or localized app alias; moves/tiles bring the window to foreground. |
| `pc_map` | Inspect the environment passport, windows with monitor index, monitors, apps, folders, and macros. |
| `clipboard` | Read or write clipboard text. |
| `system_info` | CPU, RAM, disks, and top processes. |
| `see_screen` | Answer a question about the active window or screen. |
| `play_music` | Universal Spotify playback: library/Liked/recent priority, track (`market=from_token`, highest popularity) -> artist/album -> playlist fallback; optional `artist`/user phrase parsing. |
| `play_playlist` | Play an explicitly named/local Spotify playlist (bare titles delegate to the universal resolver). |
| `play_playlist_track` | Play a specific track from a named playlist. |
| `play_set` | Build and validate a curated Spotify set; explicit `artists` lists produce an artist-only balanced mix. |
| `spotify_queue` | Add to or list the Spotify queue. |
| `spotify_control` | Pause/resume/next/previous/volume/shuffle/repeat/seek/current and client modes; transport uses verified SMTC first. |
| `spotify_dj` | Natural-language mood request through the Spotify CLI. |
| `spotify_ai_dj_prompt` | Real Spotify AI DJ prompt through ADB. |
| `spotify_devices` | List or transfer Spotify Connect playback. |
| `media_control` | SMTC now-playing and verified transport control for any player. |
| `audio_output` | List/switch render devices and get/set output or JARVIS volume. |
| `read_file` | Read a text file under `JARVIS_TOOL_ROOT`. |
| `write_file` | Create or replace a text file under `JARVIS_TOOL_ROOT`. |
| `list_dir` | List a directory under `JARVIS_TOOL_ROOT`. |
| `run_command` | Run a shell command with a 30 s timeout. |
| `open_url` | Probe an HTTP/HTTPS URL (reject 404/410/5xx and network errors) then open it via `ShellExecuteW` in the default browser or a named browser (`browser="brave"`, `"chrome"`, `"msedge"`, etc.); optional `monitor`/`focus` wait for the browser window and place/focus it in the same call. Never launches `explorer.exe`. |
| `memory` | Save, search, list, or delete durable user memories. |
| `notes` | Add, list, complete, or delete voice notes. |
| `timers` | Set timers/reminders, list them, or cancel by id. |
| `mcp__*` | Dynamically exposed MCP server tools. |
| `mcp__spotify__*` | Bundled Spotify CLI MCP: `status`, `search`, `play`, `control`, `queue`, `playlists`, `playlist`, `devices`, `whoami`. |

---

## 3. Project Structure

```text
jarvis-rs/
├── src/
│   ├── main.rs             # thin CLI: flags, console renderer, key forwarding
│   ├── lib.rs              # library facade exposing the runtime modules
│   ├── engine.rs           # headless engine: commands, events, voice loop, reminders
│   ├── config.rs           # env loading, runtime path resolution, masked config report
│   ├── audio.rs            # cpal capture, anti-aliased resampler, WAV I/O, diagnostics
│   ├── wake.rs             # always-on VAD listener, STT worker, wake phrase matching
│   ├── stt.rs              # GigaAM-v4 CLI, Qwen3-ASR fallback, ASR cleanup
│   ├── tts.rs              # worker threads, Supertonic/Silero/Piper, prefetch, interrupts
│   ├── llm.rs              # streaming SSE, tool calls, DSML parser, vision request
│   ├── tools.rs            # tool schemas and implementations
│   ├── pc_control.rs       # apps, windows, clipboard, system info
│   ├── vision.rs           # GDI screen/window capture and JPEG encoding
│   ├── memory.rs           # SQLite memories, notes, reminders
│   ├── windows_media.rs    # WASAPI ducking and SMTC media control
│   ├── mcp.rs              # rmcp client registry and server lifecycle
│   ├── aliases.rs          # aliases.json loading
│   ├── audio_output.rs     # SoundVolumeView device routing
│   └── android_dj.rs       # ADB + UIAutomator Spotify AI DJ bridge
├── src-tauri/              # optional Tauri v2 desktop shell (independent crate)
│   ├── src/main.rs         # engine bridge, tray, hotkey, IPC commands
│   ├── tauri.conf.json     # island + main windows and bundle config
│   └── icons/              # generated app icons
├── ui/                     # Vite + React + Tailwind v4 frontend
│   ├── src/                # island and main window views
│   └── package.json
├── package.json            # npm workspace + desktop dev/build scripts
├── scripts/
│   ├── agent-check.ps1     # fmt, clippy, release tests, release build, --config
│   └── mcp_test_server.py  # minimal stdio MCP echo server for client tests
├── supertonic_worker.py    # persistent Supertonic 3 TTS worker
├── silero_worker.py        # persistent Silero v5 TTS worker
├── tts_text.py             # shared Russian text normalization for TTS workers
├── system_prompt.txt       # live persona and tool rules
├── apps.json               # app alias map
├── mcp_spotify.mjs         # zero-dependency MCP stdio wrapper for the bundled Spotify CLI
├── spotify_cli/            # bundled Spotify OAuth CLI (spotify.mjs, test_pick.mjs, README)
├── mcp.example.json        # MCP server configuration template
├── aliases.example.json    # ASR/playlist override template
├── pc_map.example.json     # personal PC map template
├── user_context.example.txt # personal context template
├── .env.example            # configuration template
├── run.cmd                 # release launcher
└── docs/TESTING.md         # manual runtime test checklist
```

| Module | Responsibility |
| --- | --- |
| `main` | Thin CLI entry point: flags, console event renderer, crossterm key forwarding, one-shot diagnostics. |
| `lib` | Library facade re-exporting `config`, `engine`, audio, STT/TTS, tools, MCP, memory, vision, and Windows modules. |
| `engine` | `JarvisEngine`: typed `EngineCommand` / `EngineEvent` channels, voice loop, turn orchestration, mute/listen/interrupt/barge-mode/shutdown, reminders, media polling. |
| `config` | Clamps and defaults for every environment variable; resolves relative runtime files; masks secrets for `--config`. |
| `audio` | Captures F32/I16/U16 devices, downmixes, resamples with a second-order Butterworth low-pass, writes/reads 16 kHz WAVs. |
| `wake` | Owns the cpal stream, VAD segmenter, bounded STT job queue, wake/filler/stop matching, barge-in event channel. |
| `stt` | GigaAM-v4 subprocess (`audiocpp_cli`), optional Qwen3-ASR `sherpa-onnx` engine, hallucination filter, built-in and `aliases.json` corrections. |
| `tts` | Synthetic speech workers and prefetch playback; Supertonic -> Silero -> Piper fallback; English Piper for Latin-only sentences; generation-based cancel. |
| `llm` | OpenAI-compatible SSE client, tool-call accumulation, DSML fallback parser, vision payload, history compaction. |
| `tools` | Tool registry, web search providers, Spotify CLI, file/shell tools, memory tools, screen capture entry point. |
| `pc_control` | Start Menu/registry discovery, fuzzy app ranking, window enumeration/actions, clipboard, `sysinfo` snapshot. |
| `vision` | GDI capture at native resolution, BGRA -> RGBA, JPEG quality 80, base64. |
| `memory` | SQLite schema, CRUD, atomic reminder claim, local time parsing. |
| `windows_media` | MTA COM worker for WASAPI session ducking and SMTC sessions. |
| `mcp` | Loads `mcp.json`, spawns servers, lists tools, routes calls with per-server timeouts. |
| `aliases` | Parses `aliases.json` once and exposes ASR rules and playlist aliases. |
| `audio_output` | SoundVolumeView CSV parsing and `SetDefault`/`SetAppDefault`. |
| `android_dj` | ADB device check, UIAutomator XML parsing, taps and text entry for Spotify AI DJ. |

---

## 4. Prerequisites & Build

### Platform

- Windows 11 x64.
- Rust stable with edition 2024 support.
- Visual Studio Build Tools with the MSVC toolchain (required by the bundled
  SQLite build and native dependencies).
- PowerShell 5.1+ for `scripts/agent-check.ps1`; `run.cmd` is a batch launcher.
- Python 3 virtual environments for the Supertonic and Silero workers when
  those engines are used.

The native Windows APIs used here (WASAPI, SMTC, GDI, registry, window
messages) are not portable; this is a Windows-only build.

### Features

| Build | Command | Notes |
| --- | --- | --- |
| Default | `cargo build --release` | Includes `qwen-fallback` and `sherpa-onnx`. |
| GigaAM only | `cargo build --release --no-default-features` | Qwen3-ASR fallback is compiled out; GigaAM must be available. |

### Runtime assets

`tools/`, `models/`, `supertonic-venv/`, `silero-venv/`, and `data/` are
gitignored. Paths are resolved relative to the working directory, executable
directory, repository root, or (in development) the compile-time manifest
directory.

| Asset | Default path / command | Used by |
| --- | --- | --- |
| GigaAM CLI | `tools/audio-cpp/audiocpp_cli.exe` | `stt`, `wake` |
| GigaAM GGUF | `models/gigaam-v4-audiocpp/gigaam-v4-rnnt-q8_0.gguf` | `stt`, `wake` |
| Qwen3-ASR model | `models/qwen3-asr-1.7b-int8/` (`conv_frontend.onnx`, `encoder.int8.onnx`, `decoder.int8.onnx`, `tokenizer/`) | optional STT fallback |
| Supertonic venv | `supertonic-venv/Scripts/python.exe` | `supertonic_worker.py` |
| Silero venv | `silero-venv/Scripts/python.exe` | `silero_worker.py` |
| Piper | `tools/piper/piper/piper.exe` + `models/ru_RU-irina-medium.onnx`, `models/en_US-lessac-medium.onnx` | TTS fallback |
| SoundVolumeView | `tools/soundvolumeview/SoundVolumeView.exe` | `audio_output` only |
| Spotify CLI | bundled `spotify_cli/spotify.mjs` (override: `SPOTIFY_CLI_JS`; legacy `~/.spotify-cli/spotify.mjs` fallback); needs `node` | Spotify tools, `mcp_spotify.mjs` |
| ADB | `adb` on `PATH` or `ADB_BIN` | Spotify AI DJ |

Supertonic 3 is a persistent Python worker (44.1 kHz output; 10 voices and 31
languages). Silero is a persistent v5_ru worker with an optional English model.
Piper is invoked per sentence. `tts_text.py` normalizes digits, dates, Latin
text, units, and two-digit clock times (`17:18` -> «семнадцать часов
восемнадцать минут», `14:00` -> «четырнадцать часов ровно») for the Russian
workers.

### Build and run

```powershell
cargo build --release
.\target\release\jarvis-rs.exe --config
.\target\release\jarvis-rs.exe
# or
.\run.cmd
```

### Desktop shell (Tauri)

The optional Tauri v2 shell lives in `src-tauri/` with a Vite + React + Tailwind
UI in `ui/`. It is an independent crate, so the root CLI gate stays fast and
does not depend on `ui/dist`.

```powershell
npm --prefix ui install
npm --prefix ui run build
cargo build --release --manifest-path src-tauri/Cargo.toml
```

For UI hot reload, run `npm --prefix ui run dev` in one terminal and
`cargo run --manifest-path src-tauri/Cargo.toml --no-default-features` in
another. Direct release builds enable the bundled `custom-protocol` assets.

The shell opens a floating transparent `island` and a frameless dark `main`
window. The island uses a compact frosted pill (no rectangular WebView2 frame)
and can be set to `Всегда`, `Только при разговоре`, or `Скрыт`; the mode is
persisted and the tray menu has a matching `Показать островок`/`Скрыть
островок` item. Closing `main` hides it to the tray; left-clicking the tray
toggles it. The tray menu also opens the window, toggles microphone pause and
barge mode, and quits cleanly. `JARVIS_HOTKEY` (default `Ctrl+Shift+Space`)
toggles the main window or interrupts the current answer.

The main window uses an obsidian glass theme (`#07090E`) with a soft mesh
background, subtle noise, and cursor parallax. A compact collapsible sidebar
holds only `Диалог` and `Настройки`, while the titlebar keeps the output-device
popover on the right so the floating status island stays centered. The dialogue
view has a WebGL 3D orb (calm idle breathing, cyan listening ripples, organic
speech waves, halo fading to zero before the canvas edge) centered with quick
prompts on an empty chat and compacted at the top once the conversation starts.
The input capsule supports `+` file/screenshot attachments and `Ctrl+V` image
paste; the top-left toolbar opens the chat history drawer (load, delete, new
chat, export to Markdown). While `web_search` runs, semi-transparent live search
results with snippets appear under the assistant's status bubble, and final
source links stay under the answer.
`Settings` uses six horizontal tabs: `Models` (bento layout with a compact
`Brain` card, side-by-side `Hearing`/`Voice` cards with sliding local/API
segmented controls, active-model badges, separate status/download actions, and a
`Personality` card with personality presets, custom prompt and concise-voice
toggle), `Sound & Speech` (microphone picker, live level meter, VAD threshold,
echo/noise toggles, wake-word or push-to-talk activation, speech rate
0.8×–1.5×, output device (`Output`), voice volume, barge mode, island mode),
`API Keys` (two-column grid plus the `Spotify CLI` card: save
`SPOTIFY_CLIENT_ID` to `.env` and launch the browser OAuth login), `Services`
(real toggles for vision, memory with view/clear, web search/weather source
and clipboard, timers/reminders/media, shell safety mode with confirmation
dialog, plus MCP services), `Language` (searchable collapsible region groups
with English (American) and Russian) and `System & PC` (autostart,
start-minimized, close-to-tray, hotkey capture, voice scenario builder, and
indexed apps).

All user choices are stored in `data/settings.json` (gitignored) and overlay
the `.env` defaults on every start. This includes the interface language, LLM provider/URL/model,
STT/TTS modes and voices, speech speed, input device/VAD/AEC/NS/activation,
services toggles, personality, system behavior/hotkey, scenarios, barge mode,
preferred output device, island mode, and sidebar state. Writes use a temp file
followed by a rename. `data/secrets.dat` remains the only place for API keys
and is encrypted with Windows DPAPI; the UI only receives a masked `configured`
status. Older settings files are migrated without losing `.env` audio/wake
defaults.

Supported LLM providers are OpenCode Go, OpenAI, OpenRouter, Groq, DeepSeek,
Gemini's OpenAI-compatible endpoint, Anthropic's native `/v1/messages` API,
Ollama/LM Studio without a key, and a custom OpenAI-compatible base URL. STT
can run locally (GigaAM, Parakeet-TDT 0.6B v3 INT8, optional Qwen3-ASR) or
through OpenAI/Groq/custom `/audio/transcriptions`; TTS can run locally
(Supertonic 3, Silero, Piper) or through OpenAI/ElevenLabs/custom
`/audio/speech`. Model downloads in `Модели` write strictly into
`models/stt`/`models/tts` with a `.part` file and emit
`jarvis://download-progress` events.

By default launching `jarvis-desktop.exe` shows, unminimizes, and focuses the
main window; `Система и ПК` can enable autostart with Windows, start minimized
to the tray, or disable close-to-tray so the close button exits the app.
`tauri-plugin-single-instance` forwards a second launch to the already running
instance instead of starting a conflicting copy.
The root `npm run tauri:build` script builds `ui/`
before the release binary so `ui/dist` is never stale.

### Local release folder

`release/` is a local-only, ignored folder for built binaries and launchers. It
is not part of GitHub PRs. A typical local build is:

```powershell
npm --prefix ui run build
cargo build --release
cargo build --release --manifest-path src-tauri/Cargo.toml
# copy target\release\jarvis-rs.exe and
# src-tauri\target\release\jarvis-desktop.exe into release\
```

Run `release\run-desktop.cmd` or `release\run-cli.cmd`; the launchers keep the
working directory at the repository root so `.env`, `models/`, `tools/`, and
the Python workers resolve normally. Never copy `.env` into `release/` and never
commit `release/`, `models/`, `tools/`, or venvs.

---

## 5. CLI Reference

CLI parsing is hand-rolled and positional. Most flags are only recognized as
the first argument; `--ask` is the exception and may appear anywhere in the
argument list.

| Flag | Arguments | Behavior |
| --- | --- | --- |
| `--config` | none | Print the resolved configuration with keys masked as `<set>`/`<unset>`, then exit. |
| `--ask` | `<question...>` | Run one LLM turn with tools and MCP, print the answer, no TTS. |
| `--wav` | `[path]` (default `test.wav`) | Transcribe a WAV, run one LLM turn with MCP, print both sides. |
| `--stt-bench` | `<wav...>` | Warm up STT, transcribe each file, print latency and text. |
| `--stt` | `[path]` (default `test.wav`) | Transcribe one WAV. |
| `--wake-test` | `[path]` (default `test.wav`) | Segment a WAV and print wake/command matches. |
| `--wake-sim` | `[path]` (default `test.wav`) | Alias for `--wake-test`. |
| `--tts-bench` | `<sentence...>` | Warm up TTS, synthesize each argument as a separate sentence, print total time. |
| `--tts-test` | none | Warm up, speak a long test phrase, stop mid-playback, print stop latency. |
| `--say` | `<text...>` | Speak the text and exit. |
| `--monitor` | `[seconds]` (default `10`) | Live microphone level meter. |
| `--mic` | `[seconds]` (default `10`) | Alias for `--monitor`. |
| `--scan` | `[seconds]` (default `1`) | Record each input device briefly and report peak/RMS. |
| `--list-devices` | none | List input devices without recording. |
| `--record` | `[seconds] [path]` (defaults `3`, `rec.wav`) | Write a diagnostic WAV from the selected microphone. |
| `--tool-search` | `<query...>` | Call `web_search` directly and print the tool result. |
| `--mcp-test` | none | Initialize MCP servers, print exposed tool count and schemas, then exit. |
| `--http-test` | `[url]` | Send a GET request with the browser user agent and print the status. |

There is no separate MCP socket or daemon; `--mcp-test` initializes the
configured stdio servers and prints their exposed schemas. `--ask` and `--wav`
also initialize MCP for the turn.

### Interactive controls

| Keys | Action |
| --- | --- |
| `Enter` | Arm or refresh the command listening window without the wake word. |
| `Space`, `Esc` | Interrupt speech and cancel the current listening window. |
| `M` | Toggle mute. Muting pauses the wake listener and stops active TTS. |
| `q`, `Q` | Shut down the engine and quit. |

### Examples

```powershell
.\target\release\jarvis-rs.exe --config
.\target\release\jarvis-rs.exe --ask "What is the active window and how much RAM is free?"
.\target\release\jarvis-rs.exe --stt-bench .\your-recording.wav
.\target\release\jarvis-rs.exe --wake-test .\your-wake-recording.wav
.\target\release\jarvis-rs.exe --tts-bench "First sentence." "Second sentence."
.\target\release\jarvis-rs.exe --monitor 5
```

---

## 6. Configuration

`.env` is resolved with the same runtime path search as other files and is
loaded with `dotenvy::from_path_override`, so values in `.env` override
variables inherited from the terminal.

Relative runtime paths are resolved in this order:

1. current working directory;
2. executable directory;
3. repository root when the executable is in `target\debug` or
   `target\release`;
4. compile-time manifest directory (development fallback only).

`--config` prints the resolved values without secrets (including keys stored in
the app settings) and never writes raw keys to stdout. Boolean variables accept
`1`, `true`, `yes`, or `on` (case-insensitive), plus the Russian word for yes.

### LLM and vision

| Variable | Default | Purpose |
| --- | --- | --- |
| `LLM_API_KEY` | unset/empty | Bearer token. Empty means no Authorization header (Ollama/LM Studio). `OPENCODE_API_KEY` is a legacy fallback used only when `LLM_API_KEY` is unset. |
| `LLM_PROVIDER` | inferred | `opencode`, `openai`, `openrouter`, `groq`, `deepseek`, `gemini`, `anthropic`, `ollama`, or `custom`. The desktop settings store overrides it. |
| `LLM_URL` | — | Preferred OpenAI-compatible base URL; takes precedence over `OPENCODE_BASE_URL`. |
| `OPENCODE_BASE_URL` | `https://opencode.ai/inference/go` | Base URL when `LLM_URL` is unset. |
| `JARVIS_MODEL` | `deepseek-v4.1-flash` | Chat model. |
| `JARVIS_MAX_TOKENS` | `800` | Max output tokens, clamped to 1–32768. |
| `LLM_TEMPERATURE` | `0.2` | Clamped to 0.0–1.5. |
| `LLM_REASONING_EFFORT` | `none` | Empty value omits the field entirely. Sent for OpenCode/DeepSeek. |
| `VISION_URL` | LLM URL | Optional vision base URL. |
| `VISION_API_KEY` | LLM key | Optional vision key. |
| `VISION_MODEL` | LLM model | Optional vision model. |

Provider keys can be entered in Settings -> API keys (DPAPI) and override the
matching environment variables: `OPENAI_API_KEY`, `OPENROUTER_API_KEY`,
`GROQ_API_KEY`, `DEEPSEEK_API_KEY`, `GEMINI_API_KEY`,
`ANTHROPIC_API_KEY`, `ELEVENLABS_API_KEY`, `CUSTOM_LLM_API_KEY`,
`CUSTOM_STT_API_KEY`, and `CUSTOM_TTS_API_KEY`. All LLM provider keys found in
DPAPI or the environment are auto-detected and their `/models` lists are loaded
in Settings -> `Модели`; when the active provider has no provider-specific env
key, `LLM_API_KEY` is used as its fallback.

Base URL handling: a base ending in `/v1`, `/openai`, or `/v1beta/openai` gets
`/chat/completions`; an OpenCode host gets `/openai/v1/chat/completions`;
everything else gets `/v1/chat/completions`. Anthropic uses native
`/v1/messages` with `x-api-key` instead of the OpenAI schema.

### STT

| Variable | Default | Purpose |
| --- | --- | --- |
| `STT_ENGINE` | `gigaam` | Local model: `gigaam`, `parakeet`, or `qwen`. The settings page writes the friendly value. |
| `STT_MODE` | `local` | `local` runs a model in-process; `api` uploads the WAV to `/audio/transcriptions`. |
| `STT_API_PROVIDER` | `openai` | `openai`, `groq`, or `custom`. |
| `STT_API_URL` | `https://api.openai.com/v1` | OpenAI-compatible base URL; a full `/audio/transcriptions` URL is accepted too. |
| `STT_API_MODEL` | `gpt-4o-mini-transcribe` | Transcription model. |
| `STT_API_LANGUAGE` | `ru` | `ru`, `en`, `auto`, or a provider language code. |
| `STT_FALLBACK_QWEN` | `1` | Fall back to Qwen3-ASR when GigaAM fails. |
| `GIGAAM_BIN` | `tools/audio-cpp/audiocpp_cli.exe` | GigaAM CLI binary. |
| `GIGAAM_MODEL` | `models/gigaam-v4-audiocpp/gigaam-v4-rnnt-q8_0.gguf` | GigaAM GGUF model. A copy downloaded by the UI lives in `models/stt/gigaam/` and takes precedence. |
| `GIGAAM_THREADS` | `8` | CPU threads for the CLI. |
| `GIGAAM_LANGUAGE` | `auto` | `auto` omits the language flag. |
| `PARAKEET_DIR` | `models/stt/parakeet-tdt-0.6b-v3-int8` | Parakeet-TDT INT8 ONNX directory (`encoder`, `decoder`, `joiner`, `tokens`). |
| `PARAKEET_THREADS` | `8` | Parakeet inference threads. |
| `QWEN_ASR_DIR` | `models/qwen3-asr-1.7b-int8` | Qwen model directory. |
| `QWEN_ASR_PROVIDER` | `cpu` | `sherpa-onnx` provider. |
| `QWEN_ASR_THREADS` | `8` | Inference threads. |
| `QWEN_ASR_MAX_NEW_TOKENS` | `256` | Decoder limit. |
| `QWEN_ASR_LANGUAGE` | `Russian` | Empty value disables the language option. |
| `QWEN_ASR_DEBUG` | `0` | `sherpa-onnx` debug output. |

### Wake and conversation

| Variable | Default | Purpose |
| --- | --- | --- |
| `WAKE_ENABLED` | `1` | Always-on wake listener. |
| `CONTINUOUS_CHAT` | `1` | Follow-up window without the wake word. |
| `BARGE_IN` | `1` | Allow wake/stop phrases to interrupt playback. |
| `BARGE_IN_MIN_RMS` | `0.03` | VAD RMS gate while barge-in is active, clamped to 0.001–0.1. |
| `AEC_ENABLED` | `1` | WebRTC AEC3 using WASAPI loopback; falls back to raw mic if unavailable. |
| `NOISE_SUPPRESSION` | `1` | Standalone WebRTC noise suppression; works even when `AEC_ENABLED=0`. |
| `VOICE_ACTIVATION` | `wake` | `wake` (keyword) or `push_to_talk` (global key press starts listening). |
| `PUSH_TO_TALK_KEY` | `F8` | Global shortcut used in `push_to_talk` mode. |
| `VOICE_BARGE_MODE` | `classic` | `classic` = wake/stop/Space only; `live` = seamless voice barge-in, gated on AEC + healthy loopback. |
| `BARGE_WARMUP_MS` | `300` | Ignore post-AEC speech after TTS starts while AEC3 converges, clamped to 0–2000 ms. |
| `REALTIME_BARGE_IN` | — | Deprecated fallback when `VOICE_BARGE_MODE` is unset: `1`/`true` selects `live`. |
| `BARGE_SPEECH_TRIGGER_MS` | `160` | Consecutive post-AEC speech before live barge-in, clamped to 80–600 ms. |
| `WAKE_WORDS` | `джарвис,jarvis` | Comma/semicolon-separated phrases. |
| `WAKE_BEEP` | `0` | Beep when the wake word is detected. |
| `WAKE_SILENCE_MS` | `450` | Silence that closes a segment, clamped to 200–2000 ms. |
| `WAKE_MAX_SEGMENT_SECS` | `0` | Maximum VAD segment length; `0` uses a 180 s safety cap, otherwise up to 600 s. |
| `WAKE_VAD_MODE` | `aggressive` | `quality`, `low_bitrate`, `aggressive`, or `very_aggressive`. |
| `WAKE_TIMEOUT_SECS` | `8` | Command/follow-up window, clamped to 2–60 s. |
| `WAKE_MIN_RMS` | `0.01` | Speech gate, clamped to 0.0005–0.05. |
| `JARVIS_DEBUG` | `0` | Verbose timestamped pipeline diagnostics (VAD, STT, LLM rounds, tools, TTS, MCP) and wake debug logs. |
| `WAKE_DEBUG` | `0` | Backwards-compatible wake-only alias used when `JARVIS_DEBUG` is unset. |
| `JARVIS_LOG_STT` | `0` | Write STT stage timings (VAD/speech/tail, STT engine/ms, aliases/errors) to `data/logs/stt.log`; also toggled in Settings → Система и ПК. |
| `JARVIS_LOG_TTS` | `0` | Write TTS stage timings (warmup, synthesis/ms, playback) to `data/logs/tts.log`; also toggled in Settings → Система и ПК. |

### TTS

| Variable | Default | Purpose |
| --- | --- | --- |
| `TTS_ENGINE` | `supertonic` | Local engine: `supertonic`, `silero`, or `piper`. |
| `TTS_MODE` | `local` | `local` uses the workers/Piper; `api` uses OpenAI-compatible `/audio/speech` or ElevenLabs. |
| `TTS_API_PROVIDER` | `openai` | `openai`, `elevenlabs`, or `custom`. |
| `TTS_API_URL` | `https://api.openai.com/v1` | OpenAI-compatible speech URL or ElevenLabs base. |
| `TTS_API_MODEL` | `gpt-4o-mini-tts` | Speech model / ElevenLabs model id. |
| `TTS_API_VOICE` | `alloy` | OpenAI voice or ElevenLabs `voice_id`. |
| `TTS_MAX_SENTENCES` | `2` | Spoken sentence cap, clamped to 1–32. |
| `TTS_MAX_CHARS` | `300` | Spoken character cap, clamped to 50–5000. |
| `TTS_VOLUME` | `100` | Assistant speech volume, clamped to 0–100 and stored as 0.0–1.0. |
| `SUPERTONIC_PYTHON` | `supertonic-venv/Scripts/python.exe` | Supertonic interpreter. |
| `SUPERTONIC_SCRIPT` | `supertonic_worker.py` | Persistent worker script. |
| `SUPERTONIC_VOICE` | `M3` | Supertonic voice. |
| `SUPERTONIC_LANG` | `ru` | Supertonic language. |
| `SUPERTONIC_SPEED` | `1.0` | Speed passed to the worker. |
| `SUPERTONIC_STEPS` | `8` | Denoising steps. |
| `SILERO_PYTHON` | `silero-venv/Scripts/python.exe` | Silero interpreter. |
| `SILERO_SCRIPT` | `silero_worker.py` | Persistent worker script. |
| `SILERO_SPEAKER` | `baya` | Silero speaker. |
| `PIPER_BIN` | `tools/piper/piper/piper.exe` | Piper executable. |
| `PIPER_VOICE` | `models/ru_RU-irina-medium.onnx` | Russian Piper voice. |
| `PIPER_VOICE_EN` | `models/en_US-lessac-medium.onnx` | English Piper voice for Latin-only text. |
| `PIPER_LENGTH_SCALE` | `0.85` | Piper length scale. |
| `PIPER_SENTENCE_SILENCE` | `0.05` | Piper sentence silence. |

Engine fallback order is Supertonic -> Silero -> Piper. Supertonic handles
Latin text natively; Silero/Piper use the English Piper voice for fully Latin
sentences when available.

### Audio, paths, and integrations

| Variable | Default | Purpose |
| --- | --- | --- |
| `JARVIS_INPUT_DEVICE` | empty | Case-insensitive substring of the microphone name; empty uses the system default. |
| `SOUNDVOLUMEVIEW_BIN` | `tools/soundvolumeview/SoundVolumeView.exe` | Device listing/routing helper; set the full path if it is elsewhere. |
| `AUDIO_DEVICE_HEADPHONES` | empty | Ordered comma/semicolon hints for ambiguous "headphones" devices, e.g. `BrandA,Realtek`. |
| `AUDIO_DEVICE_SPEAKERS` | empty | Ordered comma/semicolon hints for ambiguous "speakers" devices, e.g. `BrandA,Realtek`. |
| `JARVIS_LANGUAGE` | `en-US` | Interface and assistant language (`en-US` or `ru-RU`); Settings -> Language persists the choice in `data/settings.json`. |
| `JARVIS_OUTPUT_DEVICE` | empty | Preferred output device id, restored on desktop start. |
| `ISLAND_MODE` | `always` | `always`, `active`, or `hidden`; persisted by the desktop UI. |
| `SIDEBAR_COLLAPSED` | `0` | Initial sidebar state; persisted by the desktop UI. |
| `AUDIO_DUCK_ENABLED` | `1` | Duck other sessions only while the STT worker transcribes a voice segment (not during LLM thinking/tools/TTS). |
| `AUDIO_DUCK_LEVEL` | `0.25` | Multiplier applied to original session volume, clamped to 0–1. |
| `JARVIS_APPS` | `apps.json` | App alias file. |
| `JARVIS_DB_PATH` | `data/jarvis.db` | SQLite database. |
| `JARVIS_TOOL_ROOT` | `%USERPROFILE%` | Root for file and shell tools. |
| `ADB_BIN` | `adb` | ADB executable. |
| `ADB_SERIAL` | empty | Device serial for ADB. |
| `WIGOLO_URL` | `http://127.0.0.1:3333` | Optional running Wigolo REST daemon URL; tried before the CLI. |
| `WIGOLO_BIN` | empty | Optional path to Wigolo CLI binary/script; otherwise local/npx-cached install or `npx -y wigolo@0.4.0` is used. |
| `GITHUB_TOKEN` / `GH_TOKEN` | empty | Optional GitHub token for release/changelog lookups; raises GitHub API rate limits without being logged. |
| `SPOTIFY_CLIENT_ID` | empty | Spotify Developer app Client ID for the bundled CLI/MCP; editable in Settings -> `API-ключи` -> `Spotify CLI`, which writes it to `.env` and `%APPDATA%\spotify-cli\config.json`. Client Secret is not needed (PKCE). |
| `SPOTIFY_CLI_JS` | bundled `spotify_cli/spotify.mjs` | Optional override for the Spotify CLI script used by built-in tools and `mcp_spotify.mjs`; the legacy `%USERPROFILE%\.spotify-cli\spotify.mjs` is used only when the bundled script is missing. |
| `SPOTIFY_REDIRECT_PORT` | `8890` | Local OAuth callback port for `spotify_cli/spotify.mjs login`; the Redirect URI in Spotify must be `http://127.0.0.1:<port>/callback`. |
| `SPOTIFY_MARKET` | empty | Optional two-letter market fallback for Spotify search when the saved token lacks `user-read-private`; results prefer `market=from_token` first. |
| `TAVILY_API_KEY` | empty | Optional Tavily search key; when set, Tavily is tried before Bright Data. A key saved in Settings -> API keys overrides it. |
| `BRIGHTDATA_API_KEY` | empty | Optional SERP provider key. A key saved in Settings -> API keys overrides it. |
| `BRIGHTDATA_ZONE` | `serp_api1` | Bright Data zone. |

### Local files

| File | Resolution | Format / notes |
| --- | --- | --- |
| `apps.json` | `JARVIS_APPS` | JSON object mapping an alias to an executable, URI, URL, or `.lnk` path. UTF-8 BOM tolerated; missing file is allowed. |
| `mcp.json` | fixed `mcp.json` | `servers` or `mcpServers` object. UTF-8 BOM tolerated. |
| `aliases.json` | fixed `aliases.json` | `asr_replacements` (`pattern`, `replacement`, optional `requires_any`) and `local_playlists` (`playlist`, `aliases`). |
| `pc_map.json` | fixed `pc_map.json` | `folders`, `apps`, `playlists`, `macros`, and `notes` for the environment passport and tools. |
| `user_context.txt` | fixed `user_context.txt` | Appended to the system prompt as a separate personal-context section. |
| `system_prompt.txt` | fixed `system_prompt.txt` | Re-read every turn; `{now}` placeholder. |
| `data/settings.json` | next to `JARVIS_DB_PATH` | Desktop user settings; atomic temp-file + rename write, overlays `.env`. |
| `data/chat_history.json` | next to `JARVIS_DB_PATH` | Saved desktop dialogue sessions for the history drawer. |
| `data/exports/*.md` | next to `JARVIS_DB_PATH` | Markdown exports created by `Экспорт` in the history drawer. |
| `data/secrets.dat` | next to `JARVIS_DB_PATH` | DPAPI-encrypted provider keys; never contains plaintext on disk. |
| `.env` | resolved path | Loaded before configuration; project values override the shell. |

Example `apps.json`:

```json
{
  "notepad": "notepad.exe",
  "calculator": "calc.exe",
  "browser": "https://example.com",
  "explorer": "explorer.exe"
}
```

Example `mcp.json`:

```json
{
  "servers": {
    "filesystem": {
      "command": "npx",
      "args": ["-y", "@modelcontextprotocol/server-filesystem", "path/to/allowed/dir"],
      "env": {"EXAMPLE_TOKEN": "${EXAMPLE_TOKEN}"},
      "startupTimeoutSecs": 45,
      "callTimeoutSecs": 30,
      "allowedTools": ["read_file", "list_directory"],
      "disabled": false
    },
    "spotify": {
      "command": "node",
      "args": ["C:/path/to/jarvis-rs/mcp_spotify.mjs"],
      "startupTimeoutSecs": 20,
      "callTimeoutSecs": 60
    }
  }
}
```

Example `aliases.json` shape (values are placeholders):

```json
{
  "asr_replacements": [
    {
      "pattern": "(?i)\\bexample\\b",
      "replacement": "Example",
      "requires_any": []
    }
  ],
  "local_playlists": [
    {
      "playlist": "<playlist name>",
      "aliases": ["<alias>"]
    }
  ]
}
```

Copy the tracked templates to their local names, replace placeholder values
with your own, and keep the local files gitignored: `.env.example` -> `.env`,
`mcp.example.json` -> `mcp.json`, `aliases.example.json` -> `aliases.json`,
`pc_map.example.json` -> `pc_map.json`,
`user_context.example.txt` -> `user_context.txt`.

---

## 7. Verification & Development

### Local gate

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\scripts\agent-check.ps1
```

The script runs, in order:

1. `cargo fmt --all -- --check`
2. `cargo clippy --all-targets`
3. `cargo test --release`
4. `cargo build --release`
5. `.\target\release\jarvis-rs.exe --config` when `.env` exists

It exits non-zero on the first failure. CI (`.github/workflows/ci.yml`) runs
format, clippy, release test, and release build steps on `windows-latest`.
Pushing a `v*` tag (or manually running `.github/workflows/release.yml`) builds
the Windows NSIS/MSI installers and a portable zip and attaches them to a
GitHub Release.

### Tests

`cargo test --release` runs the unit suite (currently 226 tests). Eight
`#[ignore]` tests require live hardware/network and are not part of CI:

- two Supertonic worker smoke/routing tests;
- live desktop capture (`vision`);
- live WASAPI ducking against active sessions (`windows_media`);
- live search smokes (`wigolo_cli_live_search_smoke`,
  `web_search_live_smoke`, `github_search_live_smoke`);
- live MCP catalog search (`mcp_catalog_search_live_smoke`).

Run ignored tests explicitly with:

```powershell
cargo test --release -- --ignored --nocapture
python tts_text.py
```

`tts_text.py` runs its clock-time formatting self-tests when executed directly.

### Manual runtime checks

Use `docs/TESTING.md` for the full checklist. Minimum smoke test:

```powershell
.\target\release\jarvis-rs.exe --config
.\target\release\jarvis-rs.exe --ask "What is the active window and how much RAM is free?"
.\target\release\jarvis-rs.exe --stt-bench .\your-recording.wav
.\target\release\jarvis-rs.exe --wake-test .\your-wake-recording.wav
.\target\release\jarvis-rs.exe --tts-bench "First sentence." "Second sentence."
.\run.cmd
```

In the live loop, verify:

- wake word after a pause, and no expiry while speaking;
- filler words do not become commands;
- Russian names survive STT;
- TTS starts without long gaps and no console flashes;
- barge-in with the wake word and stop phrases;
- `classic` mode never self-interrupts on speakers; `live` mode interrupts
  cleanly only with healthy loopback and after `BARGE_WARMUP_MS`;
- `переведи звук на колонки` matches on the first round, rebuilds TTS/loopback,
  and speaks from the new device;
- Spotify playlist/track/set/queue behavior, including Cyrillic/Latin titles,
  artist hints, library priority, local files, verified playback, autoplay
  after a track ends, and the `MCP spotify: 9 tools` startup line;
- Spotify CLI settings: save Client ID -> `SPOTIFY_CLIENT_ID` appears in `.env` and
  `%APPDATA%\spotify-cli\config.json`, then `Войти через Spotify` opens the browser,
  saves a full-scope `tokens.json`, and status shows `Подключён`;
- MCP Spotify status/search/play/control calls and absence of `MCP spotify:` errors;
- MCP Settings: local add/delete and catalog search/add from GitHub/mcpservers.org;
- web search for fresh facts;
- `open_app`, `window_control`, `clipboard`, and `system_info`;
- `pc_map` overview/windows/monitors/apps/folders/macros;
- MCP startup lines and absence of `MCP <name>: <error>`.

### Contribution workflow

Repository rules and the full agent workflow live in `AGENTS.md`. In short:
branch from `main` as `agent/<topic>`, keep `.env`, `mcp.json`, `models/`,
`tools/`, venvs, WAVs, logs, and caches out of commits, run the local gate, and
use Conventional Commit messages.

See [CONTRIBUTING.md](CONTRIBUTING.md) for the contributor guide,
[SECURITY.md](SECURITY.md) for private vulnerability reporting,
[PRIVACY.md](PRIVACY.md) for what stays local and what leaves the machine,
[docs/BENCHMARKS.md](docs/BENCHMARKS.md) for `[perf]` latency summaries, and
[docs/LAUNCH.md](docs/LAUNCH.md) for showcase/announcement checklists.

### License

MIT License (c) 2026 Delnexx. See [LICENSE](LICENSE). Contributions are accepted
under the same license; no CLA is required.
