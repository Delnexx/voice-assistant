# First-run bootstrap

A clean clone plus a release installer contain the code, but not the local
runtime assets. This document describes what is already automated, what is
still manual, and the design for turning it into a one-click first-run setup.

## What a clean checkout has

- Rust CLI (`cargo build --release`) and Tauri desktop shell
  (`npm --prefix ui ci`, `npm --prefix ui run build`,
  `cargo tauri build` / `npm run tauri:build`).
- Model download catalog in `src/models.rs` exposed in Settings -> Models:
  GigaAM-v4 GGUF, Parakeet-TDT v3 INT8 files, Piper Russian/English voices.
- Download engine in the desktop shell (`jarvis://download-progress`) writing
  to `models/stt` and `models/tts` with `.part` files.

## What is not automated yet

| Asset | Expected path | Used by | Current status |
| --- | --- | --- | --- |
| GigaAM CLI binary | `tools/audio-cpp/audiocpp_cli.exe` | Local GigaAM STT | Manual download/copy |
| Qwen3-ASR model files | `models/qwen3-asr-1.7b-int8/` | Optional STT fallback | Manual download |
| Supertonic model | `models/tts/supertonic` | Supertonic TTS | Downloaded by its Python runtime on first start (`auto_download`) |
| Silero model | `models/tts/silero` | Silero TTS | Downloaded by its Python runtime |
| Supertonic/Silero venvs | `supertonic-venv/`, `silero-venv/` | Python TTS workers | Manual venv + pip install |
| Piper executable | `tools/piper/piper/piper.exe` | Piper TTS fallback | Manual download |
| SoundVolumeView | `tools/soundvolumeview/SoundVolumeView.exe` | `audio_output` device routing | Optional, manual |
| Node.js | system `node` | Bundled Spotify CLI + MCP server | Required for Spotify features |
| ADB | `adb` on `PATH` or `ADB_BIN` | Spotify AI DJ | Optional |

`.env.example`, `mcp.example.json`, `aliases.example.json`,
`pc_map.example.json`, and `user_context.example.txt` are tracked templates;
copy them to the gitignored names only if you need overrides. `data/` and
`pc_map.json` are generated automatically on first start.

## Manual setup today

1. Build the CLI and desktop shell (see README section 4) or download a
   release installer/portable zip.
2. Copy `.env.example` to `.env` and set at least an LLM key or local endpoint.
3. For local Russian STT: download the GigaAM GGUF via Settings -> Models and
   place `audiocpp_cli.exe` in `tools/audio-cpp/`.
4. For English/multilingual local STT: download Parakeet in Settings -> Models
   and set `STT_ENGINE=parakeet`.
5. For local TTS: create `supertonic-venv`/`silero-venv` with the worker
   requirements and/or place the Piper executable/voices.
6. Launch the app and choose the local model in Settings.

## Target first-run flow

The goal for public releases is: **install -> launch -> setup wizard -> talk**.

1. **Detect**: on first start check `data/settings.json`, missing models,
   missing helper binaries, venvs, and API keys.
2. **Choose language and input**: English (default) or Russian, then pick a
   local or cloud path:
   - English local default: Parakeet-TDT v3 + Piper en/Supertonic.
   - Russian local default: GigaAM-v4 + Supertonic/Silero.
   - Cloud option: API key for LLM/STT/TTS.
3. **Download/extract** inside the app with progress and resume:
   - Parakeet/Piper/GigaAM GGUF are already in the catalog;
   - add GigaAM CLI archive and Piper executable to the catalog with checksum
     verification and extraction to `tools/`;
   - create Python venvs automatically or ship prebuilt workers.
4. **Verify**: synthesize a test sentence and run a short STT self-check;
   surface a clear error with a manual fallback if a component is missing.
5. **Optional services**: Spotify CLI login, SoundVolumeView, MCP catalog.

## Implementation notes

- Release installers must not bundle multi-GB models; download them on first
  run into `%LOCALAPPDATA%` or the portable app directory, never into the
  install directory under Program Files.
- Keep `data/`, `models/`, `tools/`, venvs, `.env`, and `mcp.json` gitignored.
- Verify downloads with size/checksum and write atomically (`.part` + rename).
- Windows-first: use `CREATE_NO_WINDOW` for helper processes.
