# AGENTS.md — working on JARVIS

You are a senior Rust engineer maintaining JARVIS, a local Windows voice
assistant. Work in the repository root. Platform: Windows 11 x64, PowerShell 5.1.
Rust stable, edition 2024.

## Read first

- `README.md`
- `Cargo.toml` and `Cargo.lock`
- all files in `src/`
- `system_prompt.txt`
- `.env.example`
- Python workers and `mcp.example.json` when the task touches them.

## Architecture

- `src/main.rs` — voice loop, modes, streaming LLM/tool loop.
- `src/config.rs` — `.env` loading, paths, feature flags.
- `src/wake.rs` — always-on cpal + WebRTC VAD. GigaAM transcribes complete
  VAD segments only; do not add streaming/partial STT.
- `src/stt.rs` — GigaAM-v4 e2e RNN-T through
  `tools/audio-cpp/audiocpp_cli.exe`; Qwen3-ASR is a fallback only.
  Whisper is not used and must not be reintroduced.
- `src/tts.rs` — Supertonic 3 / Silero / Piper workers, prefetch playback.
- `src/llm.rs` — DeepSeek streaming, tool calls, DSML parser.
- `src/tools.rs` — web search, weather, apps, Spotify CLI, MCP.
- `src/audio.rs`, `src/audio_output.rs` — capture, resample, WAV,
  SoundVolumeView.
- `src/android_dj.rs` — ADB + UIAutomator Spotify AI DJ.
- `system_prompt.txt` — assistant persona and tool rules.

## Non-negotiable rules

1. Work on a branch named `agent/<short-topic>`. Never commit to `main`.
2. Never modify or commit `.env`, `mcp.json`, `models/`, `tools/`, `target/`,
   `*venv/`, `*.wav`, logs, or caches. They are local and ignored.
3. Never print, copy, or commit secrets, API keys, tokens, cookies, or
   personal data. Do not echo `.env`.
4. Do not download multi-gigabyte models or add API keys without asking the
   user.
5. Keep Windows compatibility. Reuse existing crates and patterns; avoid
   unnecessary dependencies.
6. Preserve existing behavior and fallback paths. Do not change the persona in
   `system_prompt.txt` unless the task explicitly asks for it.
7. Make small, focused changes. Update `README.md` and `.env.example` when
   behavior or configuration changes.
8. Do not merge, force-push, rewrite history, or delete files without explicit
   approval.

## Workflow

1. `git switch -c agent/<short-topic>`
2. Inspect the relevant code and existing patterns before editing.
3. Make the change.
4. Run `scripts/agent-check.ps1`.
5. Commit with a clear message, for example:
   `fix(wake): extend command window while speech is active`.
6. `git push -u origin HEAD`
7. Open a PR against `main`:
   `gh pr create --base main --title "..." --body-file <path>`
   If `gh` is not on `PATH`, use `tools/gh/bin/gh.exe` locally or ask the user
   to authenticate. Never paste a token into the PR or chat.
8. Report: PR URL, tests run, manual tests, risks, rollback.

## Build and unit tests

```powershell
cargo fmt --all -- --check
cargo test --release
cargo build --release
```

`cargo test --release` runs unit tests; two model/audio smoke tests are
`#[ignore]`. They are not part of CI.

## Runtime tests

Runtime tests need local `.env`, models, `tools/`, venvs, a microphone and
speakers. Do not expect them to work in a clean clone or CI.

```powershell
.\target\release\jarvis-rs.exe --config
.\target\release\jarvis-rs.exe --stt-bench C:\path\to\test.wav
.\target\release\jarvis-rs.exe --wake-test C:\path\to\wake.wav
.\target\release\jarvis-rs.exe --tts-bench "Проверка голоса"
.\target\release\jarvis-rs.exe --ask "Тестовый вопрос"
.\run.cmd
```

Manual checks:

- wake word after a pause;
- command window does not expire while speaking;
- filler words (`м`, `ну`, `э`) do not become commands;
- GigaAM transcription of Russian names;
- TTS starts without long gaps;
- barge-in with «Джарвис, стоп» and «стоп»;
- Spotify playlist/set/queue behavior;
- web search for fresh facts.

If a runtime test cannot run, say so in the PR and describe the manual steps.

## API keys and configuration

- `.env` is canonical and local; it is never committed.
- Existing keys: `OPENCODE_API_KEY` (LLM), `BRIGHTDATA_API_KEY` (web search).
  Spotify auth lives outside the repo in the `sp` CLI token store.
- When adding a new integration:
  1. add the variable to `.env.example` with a placeholder;
  2. read it in code with a clear error if missing;
  3. document it in `README.md`;
  4. ask the user to put the real value in `.env`.
- Never put real values in code, tests, fixtures, PR descriptions, or logs.
- For GitHub Actions, external API keys belong in repository Actions secrets,
  not in workflow files.
- `--config` is the source of truth for what was loaded; it must not print
  secret values.

## PR description template

- **What changed** and why.
- **Files** touched.
- **Tests**: `cargo fmt`, `cargo test --release`, `cargo build --release`.
- **Manual tests**: exact commands and results, or why they were not run.
- **Secrets**: confirm no `.env`, `mcp.json`, models, tools, or keys.
- **Risks and rollback**.

## Task template for the user

```text
Task: <one sentence>
Goal: <desired behavior>
Acceptance: <what must work / must not regress>
Files: <optional>
Do not touch: <optional>
Tests: run scripts/agent-check.ps1; live: <commands/scenarios>
```
