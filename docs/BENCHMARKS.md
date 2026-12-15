# Latency benchmarks

Every turn prints a single `[perf]` line, for example:

```text
[12:00:00.000] [perf] voice total=4200ms first_audio=2100ms voice_e2e=3900ms | vad speech=1200ms tail=450ms | stt gigaam stt=310ms aliases=2ms | llm r1(ttft=700ms, first=1400ms, total=1800ms) | tools web_search=650ms | tts supertonic first_synth=250ms ... | play lag=80ms
```

## What can run in CI

CI has no microphone, speakers, WASAPI sessions, or local model files, so live
voice turns are not part of GitHub Actions. CI covers:

- unit tests, formatting, clippy, release build;
- `scripts/bench-summary.ps1` is the offline helper for summarising `[perf]`
  lines from a real session on your machine.

## Local benchmark run

1. Run `--stt-bench`, `--tts-bench`, `--ask`, and a few live voice turns with
   `JARVIS_DEBUG=0`.
2. Save the console output (or run with `Tee-Object run.log`).
3. Summarise:

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\scripts\bench-summary.ps1 -Path .\run.log
```

The script reports turn count, median and p95 in milliseconds for:
`total`, `voice_e2e`, `first_audio`, `stt`, `aliases`, `ttft`, and `first`
(first sentence latency), split by `voice` and `text` origins when present.

## Metrics to track across releases

| Metric | Why it matters |
| --- | --- |
| STT time (`stt=`) | Wake/command responsiveness; compare engines on the same WAV set. |
| VAD speech/tail | Trade-off between missing quiet speech and slow segmentation. |
| LLM TTFT (`ttft=`) | Perceived thinking start; provider-dependent. |
| First sentence (`first=`) | Time until TTS can start speaking. |
| First audio / `voice_e2e` | End-to-end voice feel; main user-facing number. |
| Tool durations | Spottable regressions in web search, screen capture, GitHub lookup. |
| TTS first synth + playback lag | Gaps between sentences and barge-in stop latency. |

## Suggested CI-safe evolution

1. Add a `--bench-json` CLI flag that emits the existing `TurnMetrics` as JSON
   (the event already serializes structured metrics) and unit-test the schema.
2. Add synthetic regression tests for resampling, VAD segmentation, sentence
   splitting, and perf-line parsing - all without audio hardware.
3. Publish manual benchmark tables in release notes per engine/hardware
   instead of pretending CI measures audio latency.
