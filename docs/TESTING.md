# Manual testing

Runtime tests use the local `.env`, models, `tools/`, venvs, microphone and
speakers. They are not available in a clean clone or CI.

## 1. Build and unit tests

```powershell
cargo fmt --all -- --check
cargo clippy --all-targets
cargo test --release
cargo build --release
```

## 2. Config check

```powershell
.\target\release\jarvis-rs.exe --config
```

Verify `STT_ENGINE=gigaam`, `GIGAAM_*`, `TTS_ENGINE`, wake settings and model
paths. `--config` must not print secret values.

## 3. STT

```powershell
.\target\release\jarvis-rs.exe --stt-bench C:\path\to\phrase.wav
.\target\release\jarvis-rs.exe --wake-test C:\path\to\wake.wav
```

Check:

- the complete phrase is recognized after silence;
- Russian names are not mangled;
- wake word matches;
- a short filler (`м`, `ну`, `э`) does not become a command.

## 4. TTS

```powershell
.\target\release\jarvis-rs.exe --tts-bench "Первая фраза." "Вторая фраза."
```

Check that the next sentence is synthesized while the current one plays and
there are no long gaps.

## 5. LLM and tools

```powershell
.\target\release\jarvis-rs.exe --ask "Собери подборку спокойного синтпопа"
.\target\release\jarvis-rs.exe --ask "Какие сейчас топовые сборки-порты для GTA 6?"
```

Check tool calls, web search and the answer style.

## 6. Live voice loop

```powershell
.\run.cmd
```

- say «Джарвис», wait for «Слушаю…»;
- speak a full command with a short pause in the middle;
- verify the command window does not expire while speaking;
- interrupt playback with «Джарвис, стоп» and «стоп»;
- test a Spotify playlist, a specific track and a curated set;
- test `queue_only` planning;
- test `era=old` does not include new tracks.

## 7. Repository hygiene

```powershell
git status
git ls-files | Select-String -Pattern '^\.env$|^mcp\.json$|^models/|^tools/|^target/'
```

`git status` must not show `.env`, `mcp.json`, models, tools, venvs, WAVs or
caches. If a secret reaches a commit, rotate it and rewrite history before
pushing.
