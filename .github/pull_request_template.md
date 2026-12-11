## What changed

<!-- Short summary and why. -->

## Type

- [ ] Bug fix
- [ ] Feature
- [ ] Refactor / cleanup
- [ ] Documentation / config

## Files touched

<!-- src/main.rs, src/wake.rs, ... -->

## Automated tests

- [ ] `cargo fmt --all -- --check`
- [ ] `cargo clippy --all-targets`
- [ ] `cargo test --release`
- [ ] `cargo build --release`
- [ ] `scripts/agent-check.ps1`

## Manual tests

<!-- Exact commands and results. If not run, explain why. -->

- [ ] `--config`
- [ ] `--stt-bench` on a known WAV
- [ ] `--wake-test` on a wake WAV
- [ ] `--tts-bench`
- [ ] `--ask "..."` (LLM/tools)
- [ ] Live `run.cmd`: wake, command, barge-in, music

## Secret / repository hygiene

- [ ] No `.env`, `mcp.json`, `models/`, `tools/`, `target/`, venvs, WAVs, caches
- [ ] No API keys, tokens, cookies, or personal data in the diff
- [ ] `.env.example` / `README.md` updated if config changed

## Risks and rollback

<!-- What could break, and how to revert. -->
