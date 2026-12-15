//! Bundled Spotify CLI integration.
//!
//! The script lives in `spotify_cli/spotify.mjs` inside the project and is
//! preferred over the legacy `%USERPROFILE%\.spotify-cli\spotify.mjs` copy.
//! OAuth tokens and the runtime `clientId` remain in `%APPDATA%\spotify-cli`
//! so existing logins keep working. The desktop Settings page can save
//! `SPOTIFY_CLIENT_ID` to `.env`, sync it to `config.json` (read by the CLI and
//! MCP server at runtime), and launch the browser OAuth login.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use serde::Serialize;
use serde_json::{Map, Value};

use crate::config::resolve_runtime_path;
use crate::env_store;

pub const CLIENT_ID_KEY: &str = "SPOTIFY_CLIENT_ID";
pub const CLI_DIR: &str = "spotify_cli";
pub const CLI_FILE: &str = "spotify.mjs";

/// Scopes the CLI requests during `login`; tokens missing any of them trigger
/// "re-login" in the desktop UI because Spotify answers 403 for those APIs.
pub const REQUIRED_SCOPES: &[&str] = &[
    "user-read-private",
    "user-read-playback-state",
    "user-modify-playback-state",
    "user-read-currently-playing",
    "user-library-read",
    "user-read-recently-played",
    "playlist-read-private",
    "playlist-read-collaborative",
    "playlist-modify-private",
];

const SCRIPT_OVERRIDE_VARS: [&str; 2] = ["SPOTIFY_CLI_JS", "SPOTIFY_CLI_PATH"];
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const LOGIN_TIMEOUT: Duration = Duration::from_secs(200);

static LOGIN_RUNNING: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SpotifyCliStatus {
    /// Resolved Spotify CLI script path (empty when missing).
    pub script_path: String,
    /// bundled | override | legacy | missing
    pub script_source: String,
    pub client_id_configured: bool,
    /// env (`.env`/environment) | config (`%APPDATA%\spotify-cli\config.json`) | none
    pub client_id_source: String,
    pub authorized: bool,
    pub has_refresh_token: bool,
    pub scopes: Vec<String>,
    pub missing_scopes: Vec<String>,
    pub needs_login: bool,
}

pub fn bundled_script_path() -> PathBuf {
    resolve_runtime_path(Path::new(CLI_DIR).join(CLI_FILE))
}

fn legacy_home() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
}

fn legacy_script_path() -> Option<PathBuf> {
    let path = legacy_home()?.join(".spotify-cli").join(CLI_FILE);
    path.is_file().then_some(path)
}

/// Resolve which CLI script JARVIS should run.
///
/// Order: `SPOTIFY_CLI_JS`/`SPOTIFY_CLI_PATH` override, bundled project copy,
/// legacy `~/.spotify-cli/spotify.mjs`.
pub fn resolve_script() -> Option<(PathBuf, &'static str)> {
    for var in SCRIPT_OVERRIDE_VARS {
        if let Ok(raw) = std::env::var(var) {
            let path = PathBuf::from(raw.trim().trim_matches('"'));
            if path.is_file() {
                return Some((path, "override"));
            }
        }
    }
    let bundled = bundled_script_path();
    if bundled.is_file() {
        return Some((bundled, "bundled"));
    }
    legacy_script_path().map(|path| (path, "legacy"))
}

/// `%APPDATA%\spotify-cli` — shared OAuth token/config store for the CLI and
/// `mcp_spotify.mjs`.
pub fn store_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("spotify-cli")
}

/// Build a `node <script>` command for the bundled (or override/legacy) CLI.
/// Falls back to the legacy `sp.cmd` shim when no script can be found.
pub fn command() -> tokio::process::Command {
    if let Some((script, _)) = resolve_script() {
        let mut command = tokio::process::Command::new("node");
        command.arg(script);
        #[cfg(windows)]
        command.creation_flags(CREATE_NO_WINDOW);
        return command;
    }
    let mut command = tokio::process::Command::new("cmd");
    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW);
    match legacy_home() {
        Some(home) if home.join(".spotify-cli").join("sp.cmd").is_file() => {
            command
                .arg("/C")
                .arg(home.join(".spotify-cli").join("sp.cmd"));
        }
        _ => {
            command.arg("/C").arg("sp.cmd");
        }
    }
    command
}

fn read_json_object(path: &Path) -> Option<Map<String, Value>> {
    let raw = std::fs::read_to_string(path).ok()?;
    let raw = raw.trim_start_matches('\u{feff}');
    serde_json::from_str::<Value>(raw)
        .ok()?
        .as_object()
        .cloned()
}

fn config_client_id(store_dir: &Path) -> Option<String> {
    read_json_object(&store_dir.join("config.json"))
        .and_then(|object| {
            object
                .get("clientId")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn effective_client_id(store_dir: &Path) -> Option<String> {
    config_client_id(store_dir).or_else(|| {
        std::env::var(CLIENT_ID_KEY)
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    })
}

fn validate_client_id(raw: &str) -> Result<String> {
    let id = raw.trim();
    if id.is_empty() {
        bail!("Укажите Spotify Client ID.");
    }
    if id.len() > 256 {
        bail!("Spotify Client ID слишком длинный.");
    }
    if !id
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
    {
        bail!("Spotify Client ID должен содержать только латинские буквы, цифры, «-» и «_».");
    }
    Ok(id.to_string())
}

fn write_config_client_id(store_dir: &Path, client_id: &str) -> Result<()> {
    let path = store_dir.join("config.json");
    let mut object = read_json_object(&path).unwrap_or_default();
    object.insert("clientId".to_string(), Value::String(client_id.to_string()));
    std::fs::create_dir_all(store_dir)
        .with_context(|| format!("не удалось создать {}", store_dir.display()))?;
    let mut text = serde_json::to_string_pretty(&Value::Object(object))
        .context("не удалось сохранить config.json")?;
    text.push('\n');
    let temp = path.with_extension("json.tmp");
    std::fs::write(&temp, text)
        .with_context(|| format!("не удалось записать {}", temp.display()))?;
    if path.exists() {
        std::fs::remove_file(&path)
            .with_context(|| format!("не удалось заменить {}", path.display()))?;
    }
    std::fs::rename(&temp, &path)
        .with_context(|| format!("не удалось сохранить {}", path.display()))
}

fn status_with(env_path: &Path, store_dir: &Path) -> SpotifyCliStatus {
    let (script_path, script_source) = match resolve_script() {
        Some((path, source)) => (path.display().to_string(), source.to_string()),
        None => (String::new(), "missing".to_string()),
    };

    let env_file_id =
        env_store::get(env_path, CLIENT_ID_KEY).filter(|value| !value.trim().is_empty());
    let process_id = std::env::var(CLIENT_ID_KEY)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    let config_id = config_client_id(store_dir);
    let client_id_configured = env_file_id.is_some() || config_id.is_some() || process_id.is_some();
    let client_id_source = if env_file_id.is_some() || process_id.is_some() {
        "env"
    } else if config_id.is_some() {
        "config"
    } else {
        "none"
    };

    let tokens = read_json_object(&store_dir.join("tokens.json"));
    let token_string = |key: &str| {
        tokens
            .as_ref()
            .and_then(|object| object.get(key))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    };
    let authorized =
        token_string("access_token").is_some() || token_string("refresh_token").is_some();
    let has_refresh_token = token_string("refresh_token").is_some();
    let mut scopes: Vec<String> = token_string("scope")
        .unwrap_or_default()
        .split_whitespace()
        .map(str::to_string)
        .collect();
    scopes.sort();
    scopes.dedup();
    let missing_scopes: Vec<String> = REQUIRED_SCOPES
        .iter()
        .filter(|scope| !scopes.iter().any(|item| item == *scope))
        .map(|scope| (*scope).to_string())
        .collect();
    let needs_login = !authorized || !has_refresh_token || !missing_scopes.is_empty();

    SpotifyCliStatus {
        script_path,
        script_source,
        client_id_configured,
        client_id_source: client_id_source.to_string(),
        authorized,
        has_refresh_token,
        scopes,
        missing_scopes,
        needs_login,
    }
}

pub fn status() -> SpotifyCliStatus {
    status_with(&resolve_runtime_path(".env"), &store_dir())
}

/// Keep the CLI's runtime `config.json` aligned with `.env` at startup.
/// This makes `.env` canonical while `config.json` remains the live source for
/// already-running child processes such as `mcp_spotify.mjs`.
pub fn sync_client_id_from_env() -> Result<()> {
    let Ok(raw) = std::env::var(CLIENT_ID_KEY) else {
        return Ok(());
    };
    let Ok(client_id) = validate_client_id(&raw) else {
        return Ok(());
    };
    let store_dir = store_dir();
    if config_client_id(&store_dir).as_deref() == Some(client_id.as_str()) {
        return Ok(());
    }
    write_config_client_id(&store_dir, &client_id)
}

fn save_client_id_with(env_path: &Path, store_dir: &Path, raw: &str) -> Result<SpotifyCliStatus> {
    let client_id = validate_client_id(raw)?;
    env_store::set_values(env_path, &[(CLIENT_ID_KEY, Some(client_id.as_str()))])?;
    write_config_client_id(store_dir, &client_id)?;
    Ok(status_with(env_path, store_dir))
}

/// Save the Spotify Client ID into `.env` and the CLI runtime config.
pub fn save_client_id(raw: &str) -> Result<SpotifyCliStatus> {
    save_client_id_with(&resolve_runtime_path(".env"), &store_dir(), raw)
}

struct LoginGuard;

impl Drop for LoginGuard {
    fn drop(&mut self) {
        LOGIN_RUNNING.store(false, Ordering::SeqCst);
    }
}

/// Run the bundled CLI OAuth login (`login --client-id <saved id>`).
/// The CLI opens the default browser and waits for the local callback.
pub async fn login() -> Result<()> {
    let (script, _) = resolve_script()
        .ok_or_else(|| anyhow!("Скрипт Spotify CLI не найден. Проверьте папку spotify_cli."))?;
    let client_id = effective_client_id(&store_dir())
        .ok_or_else(|| anyhow!("Сначала сохраните Spotify Client ID."))?;
    let client_id = validate_client_id(&client_id)?;

    if LOGIN_RUNNING
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        bail!("Вход через Spotify уже выполняется. Завершите его в браузере.");
    }
    let _guard = LoginGuard;

    let mut command = tokio::process::Command::new("node");
    command
        .arg(&script)
        .arg("login")
        .arg("--client-id")
        .arg(&client_id)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW);

    let child = command
        .spawn()
        .context("не удалось запустить Node.js для Spotify CLI")?;
    let output = tokio::time::timeout(LOGIN_TIMEOUT, child.wait_with_output())
        .await
        .map_err(|_| anyhow!("Время ожидания входа через Spotify истекло (200 с)."))?
        .context("ошибка ожидания Spotify CLI")?;
    if !output.status.success() {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = format!("{} {}", stdout.trim(), stderr.trim())
            .trim()
            .to_string();
        if detail.is_empty() {
            bail!("Spotify CLI завершился с ошибкой входа.");
        }
        bail!("Spotify CLI: {}", truncate(&detail, 300));
    }
    Ok(())
}

fn truncate(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(limit).collect();
        out.push('…');
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "jarvis-spotify-cli-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or_default()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn reports_env_source_and_missing_scopes() {
        let dir = temp_dir("status");
        let env_path = dir.join(".env");
        let store = dir.join("store");
        std::fs::create_dir_all(&store).unwrap();
        std::fs::write(&env_path, "SPOTIFY_CLIENT_ID=env-client-id\n").unwrap();
        std::fs::write(
            store.join("config.json"),
            r#"{"clientId":"config-client-id"}"#,
        )
        .unwrap();
        std::fs::write(
            store.join("tokens.json"),
            r#"{"access_token":"a","refresh_token":"r","scope":"user-read-private user-modify-playback-state"}"#,
        )
        .unwrap();

        let status = status_with(&env_path, &store);
        assert!(status.client_id_configured);
        assert_eq!(status.client_id_source, "env");
        assert!(status.authorized);
        assert!(status.has_refresh_token);
        assert!(
            status
                .missing_scopes
                .contains(&"user-library-read".to_string())
        );
        assert!(
            !status
                .missing_scopes
                .contains(&"user-read-private".to_string())
        );
        assert!(status.needs_login);

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn full_scope_token_does_not_require_login() {
        let dir = temp_dir("full");
        let env_path = dir.join(".env");
        let store = dir.join("store");
        std::fs::create_dir_all(&store).unwrap();
        let scope = REQUIRED_SCOPES.join(" ");
        std::fs::write(
            store.join("tokens.json"),
            format!(r#"{{"access_token":"a","refresh_token":"r","scope":"{scope}"}}"#),
        )
        .unwrap();

        let status = status_with(&env_path, &store);
        assert!(!status.client_id_configured);
        assert_eq!(status.client_id_source, "none");
        assert!(status.authorized);
        assert!(status.missing_scopes.is_empty());
        assert!(!status.needs_login);

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn save_writes_env_file_and_runtime_config() {
        let dir = temp_dir("save");
        let env_path = dir.join(".env");
        let store = dir.join("store");
        std::fs::write(&env_path, "# keep me\nOPENCODE_API_KEY=test\n").unwrap();

        let status = save_client_id_with(&env_path, &store, "  abc123  ").unwrap();
        assert!(status.client_id_configured);
        assert_eq!(status.client_id_source, "env");
        assert_eq!(
            env_store::get(&env_path, CLIENT_ID_KEY).as_deref(),
            Some("abc123")
        );
        assert!(
            std::fs::read_to_string(&env_path)
                .unwrap()
                .contains("# keep me")
        );
        let config = read_json_object(&store.join("config.json")).unwrap();
        assert_eq!(
            config.get("clientId").and_then(Value::as_str),
            Some("abc123")
        );

        assert!(save_client_id_with(&env_path, &store, "bad id").is_err());
        assert!(save_client_id_with(&env_path, &store, "").is_err());

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn sync_is_a_noop_without_env_value() {
        // No assertion on the user's real store: just make sure the early
        // return path cannot fail when SPOTIFY_CLIENT_ID is absent.
        if std::env::var_os(CLIENT_ID_KEY).is_none() {
            assert!(sync_client_id_from_env().is_ok());
        }
    }
}
