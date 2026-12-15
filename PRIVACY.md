# Privacy

JARVIS is local-first. It has no analytics, telemetry, crash reporting, or
phone-home code. The project does not operate any servers.

## Data stored on your computer

| Data | Location | Notes |
| --- | --- | --- |
| Configuration | `.env`, `data/settings.json` | `.env` is local and gitignored. |
| API keys | `data/secrets.dat` | Encrypted with Windows DPAPI (current user). |
| Chat history | `data/chat_history.json` | Sessions, reasoning blocks, timings. |
| Memory, notes, reminders | `data/jarvis.db` | SQLite. |
| STT/TTS diagnostic logs | `data/logs/stt.log`, `data/logs/tts.log` | Off by default; enable in Settings. |
| Personal overrides | `aliases.json`, `pc_map.json`, `user_context.txt`, `mcp.json` | Gitignored, created by you. |
| Models and helper binaries | `models/`, `tools/`, venvs | Downloaded or installed locally. |
| Spotify OAuth token | `%APPDATA%\spotify-cli` | Managed by the bundled Spotify CLI. |

## When data leaves your computer

Only for features you configure or invoke:

- **LLM / vision requests** go to the provider you select (default OpenCode
  endpoint, or your chosen OpenAI-compatible/local server). The prompt includes
  the recent conversation, the system prompt, up to 12 recent memories, and
  `user_context.txt` if present.
- **Cloud STT/TTS** only if you switch `STT_MODE=api` or configure a cloud TTS
  provider; audio/text is sent to that provider.
- **Web search / weather / page fetch** queries go to the configured search
  providers and Open-Meteo.
- **GitHub research** queries go to the GitHub API (optional token).
- **Spotify** tools talk to the Spotify Web API using your account token.
- **MCP servers** receive the tool arguments the model sends to them.
- **Model downloads** use Hugging Face and provider model APIs.

With local LLM/STT/TTS engines and web tools disabled, voice turns stay on the
machine.

## Deleting your data

Close JARVIS and delete the relevant local files: `data/`, `.env`, `mcp.json`,
`aliases.json`, `pc_map.json`, `user_context.txt`, and
`%APPDATA%\spotify-cli` if you signed in to Spotify. Nothing needs to be
deleted on any server because the project has none.
