# Contributing to JARVIS

Thanks for wanting to help. JARVIS is a Windows-first, local-first voice
assistant written in Rust with a Tauri/React desktop shell.

## Ground rules

- Be kind and specific in issues and reviews.
- Never commit secrets or personal data: `.env`, `mcp.json`, `aliases.json`,
  `pc_map.json`, `user_context.txt`, `data/`, `models/`, `tools/`, `release/`,
  venvs, WAVs, logs, and caches are local-only and gitignored.
- Do not add hardcoded personal slang, artist names, or domain hacks to
  `src/*.rs`; put aliases and dictionaries in config/data files.
- Keep Windows 11 compatibility: no blocking `std::process::Command` or
  `std::thread::sleep` inside async functions, and spawn background helpers
  with `CREATE_NO_WINDOW`.
- Contributions are accepted under the repository's MIT license (inbound =
  outbound). No CLA is required.

## Development setup

Prerequisites: Windows 11 x64, Rust stable (edition 2024), Visual Studio Build
Tools (MSVC), Node.js 20+, Python 3.10+ only if you use the optional local TTS
workers.

```powershell
npm --prefix ui ci
npm --prefix ui run build
cargo build --release
cargo test --release
```

Runtime assets (STT/TTS models and helper binaries) are not tracked in git. See
`docs/BOOTSTRAP.md` for the current manual setup and `docs/LANGUAGES.md` for
language/engine choices.

## Before opening a pull request

Run the local gate:

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\scripts\agent-check.ps1
```

This runs `cargo fmt --all -- --check`, `cargo clippy --all-targets`,
`cargo test --release`, `cargo build --release`, and `--config` when `.env`
exists. CI runs fmt, clippy, tests, and build on `windows-latest`.

- Branch from `main` as `agent/<short-topic>` (or your fork).
- Use Conventional Commit messages, for example
  `fix(wake): extend command window while speech is active`.
- Keep changes focused; update `README.md` and `.env.example` when behavior or
  configuration changes.
- Describe manual runtime checks you ran, or explain why they were not run.

## Good first contributions

- Translations: see `docs/LANGUAGES.md` for how UI strings, prompts, wake words,
  and engines are wired today.
- Documentation: setup guides, troubleshooting notes, screenshots.
- Tests for modules that currently rely only on manual checks.
- Bug reports with exact `--config` output (secrets are masked), log excerpts,
  and reproduction steps.

## Where things live

| Area | Files |
| --- | --- |
| Voice loop / engine | `src/engine.rs`, `src/wake.rs`, `src/audio.rs` |
| STT / TTS | `src/stt.rs`, `src/tts.rs`, `*_worker.py`, `tts_text.py` |
| LLM / tools / MCP | `src/llm.rs`, `src/tools.rs`, `src/mcp.rs`, `src/mcp_catalog.rs` |
| Windows integration | `src/pc_control.rs`, `src/vision.rs`, `src/windows_media.rs`, `src/audio_output.rs` |
| Desktop shell / UI | `src-tauri/`, `ui/src/` |
| Prompts and samples | `system_prompt.txt`, `system_prompt_en.txt`, `*.example.json` |
| Docs | `README.md`, `docs/` |
