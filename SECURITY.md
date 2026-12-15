# Security Policy

## Supported versions

JARVIS is pre-1.0. Security fixes are made on `main` and included in the next
release tag.

## Reporting a vulnerability

Please do **not** open a public issue for security problems. Use GitHub's
private vulnerability reporting:

1. Go to the repository's **Security -> Advisories -> Report a vulnerability**.
2. Include the affected version/commit, Windows version, reproduction steps,
   and the impact you expect.

If private reporting is unavailable, contact the maintainer privately through
the GitHub profile before publishing details.

Never include real API keys, tokens, cookies, `.env` contents, `mcp.json`
secrets, or personal chat data in a report. `jarvis-rs.exe --config` masks
secrets and is the preferred way to share configuration state.

## Scope

In scope:

- the Rust CLI and engine (`src/`),
- the Tauri desktop shell and UI (`src-tauri/`, `ui/`),
- bundled Node helpers (`mcp_spotify.mjs`, `spotify_cli/`),
- secret storage and configuration handling.

Out of scope:

- vulnerabilities in third-party LLM/STT/TTS providers or MCP servers you
  configure yourself,
- malicious prompt content that only affects model output,
- issues requiring physical access to an unlocked machine.

## Security model notes

- API keys saved in Settings are encrypted with Windows DPAPI in
  `data/secrets.dat`; `.env` and `data/` are gitignored.
- The desktop webview uses a restrictive Content Security Policy; the UI talks
  to the engine over Tauri IPC only.
- MCP servers are child processes configured in `mcp.json` and run with your
  user's privileges. Only enable servers you trust.
- `run_command` uses a small blocklist plus optional confirmation mode; it is
  not a sandbox. Review Settings -> Services before enabling it.
- File tools are confined to `JARVIS_TOOL_ROOT`.
- Telemetry: none.
