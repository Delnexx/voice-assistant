# Languages and engines

JARVIS is English-first (`en-US` is the default language, UI strings and
`system_prompt_en.txt` are in English) and ships a Russian locale (`ru-RU`).
This page lists what works for which language today and what is still needed
before another language is a first-class citizen.

## Current status

| Layer | English (`en-US`) | Russian (`ru-RU`) | Other languages |
| --- | --- | --- | --- |
| UI strings | Yes | Yes | Needs locale extraction |
| Assistant prompt | `system_prompt_en.txt` | `system_prompt.txt` | Add prompt + selector |
| Wake words | `jarvis` | `джарвис`, `jarvis` | Configurable via `WAKE_WORDS`, but filler/stop matchers are Russian-biased |
| Local STT | Parakeet / GigaAM / Qwen3-ASR / API | GigaAM (default) / Parakeet / Qwen3-ASR / API | Parakeet (25 European languages), Qwen3-ASR, or cloud API |
| Local TTS | Supertonic / Silero en / Piper en / API | Supertonic / Silero v5_ru / Piper ru / API | Supertonic 3 (31 languages), Piper voices, or cloud API |

Known gaps for "any language":

- `ui/src/lib/i18n.tsx` stores inline `t(en, ru)` pairs and the `AppLanguage`
  type only allows `en-US` and `ru-RU`. Adding a language currently means
  editing components, not adding one JSON locale file.
- Some language-specific heuristics live in Rust: stop/filler words and
  transliteration in `wake.rs`, command parsing and Spotify examples in
  `tools.rs`, app aliases in `pc_control.rs`, device keywords in
  `audio_output.rs`, model descriptions in `models.rs`. Each must move to
  locale/config data before a new language works well.
- Default local engines still favour Russian: `STT_ENGINE=gigaam` and the
  TTS chain starting with Supertonic/Silero. Non-Russian users should pick a
  language-appropriate engine in Settings -> Models.

## Engine matrix

### Speech-to-text (local)

| Engine | Model | Languages | Notes |
| --- | --- | --- | --- |
| GigaAM-v4 | `gigaam-v4-rnnt-q8_0.gguf` via `tools/audio-cpp/audiocpp_cli.exe` | Russian + English | Default; lightweight, fast on CPU. CLI binary must be present locally. |
| Parakeet-TDT 0.6B v3 | INT8 ONNX (`models/stt/parakeet-tdt-0.6b-v3-int8`) | 25 European languages | Download in Settings -> Models. Good English/multilingual CPU option. |
| Qwen3-ASR 1.7B | `models/qwen3-asr-1.7b-int8` via `sherpa-onnx` | Multilingual | Optional fallback (`STT_FALLBACK_QWEN=1`); needs manual model files. |
| API | OpenAI / Groq / custom `/audio/transcriptions` | Provider-dependent | Set `STT_MODE=api`; audio leaves the machine. |

### Text-to-speech

| Engine | Languages | Notes |
| --- | --- | --- |
| Supertonic 3 | 31 languages, 10 voices | Persistent Python worker (44.1 kHz); mounted model OpenRAIL-M. |
| Silero v5 | Russian (`v5_ru`) + optional English (`v3_en`) | Persistent Python worker; offline. |
| Piper | Russian (`ru_RU-irina`), English (`en_US-lessac`) | Per-sentence executable fallback; needs `tools/piper/piper/piper.exe`. |
| API | OpenAI / ElevenLabs / custom `/audio/speech` | Provider-dependent; text leaves the machine. |

## Recommended configuration by language

English (`en-US`):

- STT: Parakeet-TDT v3 (download in Settings -> Models) or a cloud API.
- TTS: Piper `en_US-lessac` (needs the executable) or Supertonic 3; use
  Silero only if the English model is available.
- Wake word: `jarvis`.
- Prompt: default English (`system_prompt_en.txt`).

Russian (`ru-RU`):

- STT: GigaAM-v4 with Qwen3-ASR fallback.
- TTS: Supertonic 3 -> Silero v5_ru -> Piper `ru_RU-irina`.
- Wake words: `джарвис,jarvis` (default).

Other languages: today the path of least resistance is a cloud STT/TTS API or
Supertonic 3 for TTS plus Qwen3-ASR/Parakeet (where supported) for STT, with
English prompt and UI. Full UI localization needs the extraction described
below.

## Adding a language (roadmap)

1. **UI locale files**: replace `t(en, ru)` pairs with keyed dictionaries
   (`ui/src/locales/<lang>.json`) and register locale metadata (code, name,
   search keywords) in `i18n.tsx`.
2. **Prompt**: add `system_prompt_<lang>.txt` and map language code -> prompt
   file in `config.rs`.
3. **Language data**: move filler/stop words, transliteration tables, command
   examples, app aliases, and device keywords into per-language data files.
4. **Engine defaults**: choose sensible default STT/TTS engines per language
   and expose them in the first-run setup.
5. **Tests and docs**: add unit tests for matchers and update this matrix.

Contributions for point 1 and point 2 are welcome now; points 3-4 are tracked
as the main i18n refactor milestone.
