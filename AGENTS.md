# AGENTS.md — working on JARVIS

You are a senior Rust engineer maintaining and evolving JARVIS, a local Windows
voice-first PC assistant. Work in the repository root.
Platform: Windows 11 x64, PowerShell 5.1. Rust stable, edition 2024.

## PowerShell 5.1 note

PowerShell 5.1 does **not** support `&&`. Run commands on separate lines or
check `$LASTEXITCODE` explicitly between steps.

## Read first

- `README.md`
- `Cargo.toml` (only read `Cargo.lock` when debugging dependency resolution)
- relevant files in `src/` (or all of `src/` for cross-cutting tasks)
- `system_prompt.txt` and `.env.example`
- `apps.json`, `mcp.example.json`, and Python workers (`*_worker.py`, `tts_text.py`)
  when the task touches them.

## Architecture

- `src/main.rs` — voice loop, modes, streaming LLM/tool loop.
- `src/config.rs` — configuration loading, paths, feature flags.
- `src/wake.rs` — always-on cpal + WebRTC VAD. GigaAM transcribes complete
  VAD segments only; do not add streaming/partial STT (a dedicated lightweight
  wake-word detector before STT is acceptable if explicitly requested).
- `src/stt.rs` — GigaAM-v4 e2e RNN-T through
  `tools/audio-cpp/audiocpp_cli.exe`; Qwen3-ASR is a fallback only.
  Whisper is not used and must not be reintroduced.
- `src/tts.rs` — Supertonic 3 / Silero / Piper workers, prefetch playback.
- `src/llm.rs` — OpenAI-compatible / DeepSeek streaming, tool calls, DSML parser.
- `src/tools.rs` — web search, weather, apps, Spotify CLI, file/shell tools.
- `src/mcp.rs` — MCP client registry (`rmcp`) and server lifecycle.
- `src/audio.rs`, `src/audio_output.rs` — capture, resample, WAV,
  SoundVolumeView / Windows audio routing.
- `src/android_dj.rs` — ADB + UIAutomator Spotify AI DJ.
- `system_prompt.txt` — assistant persona and tool rules.

## Non-negotiable rules

1. Always branch off `main` using `agent/<short-topic>`. Never commit directly to
   `main`; it is protected by a repository ruleset and direct pushes are rejected.
2. Never modify or commit `.env`, `mcp.json`, `models/`, `tools/`, `target/`,
   `*venv/`, `*.wav`, logs, or caches. They are local and ignored.
3. Never print, copy, or commit secrets, API keys, tokens, cookies, or
   personal data. Do not echo `.env`.
4. Do not download multi-gigabyte models or add API keys without asking the user.
5. Keep Windows 11 compatibility:
   - Do not run blocking `std::process::Command` or `std::thread::sleep` inside
     `async fn`; use `tokio::process` or `tokio::task::spawn_blocking`.
   - Pass `CREATE_NO_WINDOW` (`0x0800_0000`) when spawning background helpers
     (`cmd`, `python`, `piper`, `adb`, `SoundVolumeView`, etc.).
   - Never rely on `env!("CARGO_MANIFEST_DIR")` for runtime file paths; resolve
     relative to the executable directory with a working-directory fallback.
   - Never hardcode personal slang, artists, or domain hacks in `src/*.rs`; put
     aliases and dictionaries in config/data files.
6. Reuse existing crates and patterns; avoid unnecessary dependencies.
7. For `fix` tasks: preserve existing behavior and fallback paths, make small
   focused changes, and do not alter the persona in `system_prompt.txt` unless
   explicitly asked. For `refactor` or `feature` tasks, follow the task scope.
8. Update `README.md` and `.env.example` whenever behavior or configuration changes.
9. Do not merge, force-push, rewrite history, or delete files without explicit
   approval.

## Workflow

1. Sync local `main` with GitHub and branch off it:
   `git fetch origin main`
   `git switch main`
   `git pull --ff-only origin main`
   `git switch -c agent/<short-topic>`
   (If the working tree has uncommitted local changes, stop and ask the user before switching.)
2. Inspect the relevant code and existing patterns before editing.
3. Make the change.
4. Run `scripts/agent-check.ps1` (if missing, run `cargo fmt --all -- --check`,
   `cargo clippy --all-targets`, `cargo test --release`, `cargo build --release`).
5. Commit with a clear Conventional Commit message, e.g.:
   `fix(wake): extend command window while speech is active`
6. If remote push & `gh` are available:
   `git push -u origin HEAD`
   `gh pr create --base main --title "..." --body-file <path>`
   (If `gh` is not on `PATH`, check `tools/gh/bin/gh.exe`. Never paste tokens.
   If working offline / without push access, stop after commit and output the
   PR description.)
7. Report in chat:
   - PR URL (and branch/commit),
   - checks run and manual tests,
   - risks and rollback,
   - **Changed files as raw GitHub URLs** from `git diff --name-status origin/main...HEAD` in two short plain lists (one for the PR branch before merge, one for `main` after merge; mark deleted files as `(deleted)`):
     - Branch raw links: `https://raw.githubusercontent.com/Delnexx/voice-assistant/<branch>/<path>`
     - Main raw links: `https://raw.githubusercontent.com/Delnexx/voice-assistant/main/<path>`

## Build and unit tests

```powershell
cargo fmt --all -- --check
cargo clippy --all-targets
cargo test --release
cargo build --release
```

`cargo test --release` runs unit tests; two model/audio smoke tests are
`#[ignore]` and are not part of CI.

## Runtime tests

Runtime tests need the local `.env`, models, `tools/`, venvs, a microphone and
speakers. Do not expect them to work in a clean clone or CI.

```powershell
.\target\release\jarvis-rs.exe --config
.\target\release\jarvis-rs.exe --stt-bench C:\path\to\test.wav
.\target\release\jarvis-rs.exe --wake-test C:\path\to\wake.wav
.\target\release\jarvis-rs.exe --tts-bench "Проверка голоса"
.\target\release\jarvis-rs.exe --ask "Тестовый вопрос"
.\run.cmd
```

Manual checks (verify whichever apply to the task):

- wake word after a pause;
- command window does not expire while speaking;
- filler words (`м`, `ну`, `э`) do not become commands;
- GigaAM transcription of Russian names;
- TTS starts without long gaps and has no console window flashes;
- barge-in with «Джарвис, стоп» and «стоп»;
- Spotify playlist/set/queue behavior;
- web search for fresh facts;
- MCP: startup stderr shows `MCP <name>: N tools` and no
  `mcp.json: invalid JSON` or `MCP <name>: <error>` lines.

If a runtime test cannot run, say so in the PR and describe the manual steps.

## API keys and configuration

- `.env` is canonical and local; it is never committed.
- Existing keys: `OPENCODE_API_KEY` (LLM), `BRIGHTDATA_API_KEY` (web search).
- Spotify auth lives outside the repo in the `sp` CLI token store.

When adding a new integration:

1. add the variable to `.env.example` with a placeholder;
2. read it in code with a clear error if required and missing (or cleanly
   disable only that optional feature if the key is optional);
3. document it in `README.md`;
4. ask the user to put the real value in `.env`.

Never put real values in code, tests, fixtures, PR descriptions, or logs.
For GitHub Actions, external API keys belong in repository Actions secrets,
not in workflow files.
`--config` is the source of truth for what was loaded; it must mask or omit
all secret values.

## PR description template

- **What changed** and why.
- **Files** touched.
- **Checks**: `cargo fmt`, `cargo clippy`, `cargo test --release`,
  `cargo build --release`.
- **Manual tests**: exact commands and results, or why they were not run.
- **Secrets**: confirm no `.env`, `mcp.json`, models, tools, or keys.
- **Risks and rollback**.

## Task template for the user

```text
Mode: fix | refactor | feature
Task: <one sentence>
Goal: <desired behavior>
Acceptance: <what must work / what must not regress>
Files: <optional>
Do not touch: <optional>
Tests: run scripts/agent-check.ps1; live: <commands/scenarios>
```
