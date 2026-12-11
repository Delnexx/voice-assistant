use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use tokio::process::Command;

use crate::config::Config;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const DJ_URI: &str = "spotify:playlist:37i9dQZF1EYkqdzj48dyYq";
const SPOTIFY_PKG: &str = "com.spotify.music";

/// Drives Spotify AI DJ inside a background Android emulator over ADB.
/// Spotify exposes DJ text requests only in the mobile app, so the assistant
/// talks to the Android client exactly like a phone would.
pub struct AndroidDjBridge {
    adb_bin: String,
    serial: Option<String>,
}

#[derive(Debug, Clone)]
struct UiNode {
    class: String,
    text: String,
    content_desc: String,
    resource_id: String,
    clickable: bool,
    cx: i32,
    cy: i32,
}

impl AndroidDjBridge {
    /// Tool dispatch constructs the bridge without a `&Config`, so use the
    /// config published by `main`. Falls back to bare `adb` before startup.
    pub fn from_env() -> Self {
        match Config::active() {
            Some(cfg) => Self::from_config(cfg),
            None => AndroidDjBridge {
                adb_bin: "adb".to_string(),
                serial: None,
            },
        }
    }

    pub fn from_config(cfg: &Config) -> Self {
        AndroidDjBridge {
            adb_bin: cfg.adb_bin.clone(),
            serial: cfg.adb_serial.clone(),
        }
    }

    fn command(&self) -> Command {
        let mut command = Command::new(&self.adb_bin);
        if let Some(serial) = &self.serial {
            command.args(["-s", serial]);
        }
        command
    }

    async fn adb(&self, args: &[&str]) -> Result<String> {
        let mut command = self.command();
        command
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        #[cfg(windows)]
        command.creation_flags(CREATE_NO_WINDOW);

        let output = tokio::time::timeout(Duration::from_secs(15), command.output())
            .await
            .context("ADB command timed out")??;

        if !output.status.success() {
            let error = String::from_utf8_lossy(&output.stderr);
            bail!("adb {:?} failed: {}", args, error.trim());
        }
        Ok(String::from_utf8_lossy(&output.stdout).to_string())
    }

    async fn ensure_ready(&self) -> Result<()> {
        let devices = self.adb(&["devices"]).await?;
        let online = devices
            .lines()
            .skip(1)
            .any(|line| line.trim().ends_with("device"));
        if !online {
            bail!(
                "Фоновый Android-эмулятор не найден в `adb devices`. \
                 Запусти AVD: emulator -avd <name> -no-window -no-boot-anim"
            );
        }
        // Keep the virtual screen awake for UI automation.
        let _ = self.adb(&["shell", "svc", "power", "stayon", "true"]).await;
        let _ = self.adb(&["shell", "input", "keyevent", "224"]).await;
        Ok(())
    }

    async fn dump_ui(&self) -> Result<Vec<UiNode>> {
        let _ = self
            .adb(&["shell", "uiautomator", "dump", "/sdcard/jarvis_ui.xml"])
            .await?;
        let xml = self
            .adb(&["exec-out", "cat", "/sdcard/jarvis_ui.xml"])
            .await?;
        let start = xml.find("<?xml").unwrap_or(0);
        let document =
            roxmltree::Document::parse(&xml[start..]).context("failed to parse UIAutomator XML")?;

        let mut nodes = Vec::new();
        for node in document
            .descendants()
            .filter(|node| node.has_tag_name("node"))
        {
            let bounds = node.attribute("bounds").unwrap_or("");
            if let Some((cx, cy)) = parse_bounds_center(bounds) {
                nodes.push(UiNode {
                    class: node.attribute("class").unwrap_or("").to_string(),
                    text: node.attribute("text").unwrap_or("").to_string(),
                    content_desc: node.attribute("content-desc").unwrap_or("").to_string(),
                    resource_id: node.attribute("resource-id").unwrap_or("").to_string(),
                    clickable: node.attribute("clickable") == Some("true"),
                    cx,
                    cy,
                });
            }
        }
        Ok(nodes)
    }

    async fn tap(&self, x: i32, y: i32) -> Result<()> {
        let sx = x.to_string();
        let sy = y.to_string();
        self.adb(&["shell", "input", "tap", &sx, &sy]).await?;
        Ok(())
    }

    pub async fn start_dj(&self) -> Result<String> {
        self.ensure_ready().await?;
        self.adb(&[
            "shell",
            "am",
            "start",
            "-a",
            "android.intent.action.VIEW",
            "-d",
            DJ_URI,
            "-p",
            SPOTIFY_PKG,
        ])
        .await?;
        tokio::time::sleep(Duration::from_millis(1800)).await;
        Ok("Запустил AI DJ в фоновом Android-клиенте.".to_string())
    }

    pub async fn send_prompt(&self, prompt_en: &str) -> Result<String> {
        self.ensure_ready().await?;
        let prompt = sanitize_ascii_prompt(prompt_en);
        if prompt.is_empty() {
            bail!("Пустой промпт для AI DJ");
        }

        let nodes = self.dump_ui().await?;
        let in_spotify = nodes
            .iter()
            .any(|node| node.resource_id.starts_with(SPOTIFY_PKG));
        if !in_spotify {
            self.start_dj().await?;
        }

        if !self.try_focus_input().await? {
            self.tap_dj_button().await?;
            tokio::time::sleep(Duration::from_millis(900)).await;
            if !self.try_focus_input().await? {
                self.start_dj().await?;
                self.tap_dj_button().await?;
                tokio::time::sleep(Duration::from_millis(900)).await;
                if !self.try_focus_input().await? {
                    bail!(
                        "Не нашёл поле ввода AI DJ. Проверь экран: \
                         adb exec-out uiautomator dump /dev/tty"
                    );
                }
            }
        }

        let escaped = prompt.replace(' ', "%s");
        self.adb(&["shell", "input", "text", &escaped]).await?;
        tokio::time::sleep(Duration::from_millis(300)).await;

        let after = self.dump_ui().await?;
        if let Some(send) = find_button_by_keywords(&after, &["send", "отправить", "submit"])
        {
            self.tap(send.cx, send.cy).await?;
        } else {
            self.adb(&["shell", "input", "keyevent", "66"]).await?;
        }

        Ok(format!("Передал запрос в Spotify AI DJ: \"{prompt}\""))
    }

    pub async fn switch_it_up(&self) -> Result<String> {
        self.ensure_ready().await?;
        self.tap_dj_button().await?;
        tokio::time::sleep(Duration::from_millis(700)).await;
        let nodes = self.dump_ui().await?;
        if let Some(button) = find_button_by_keywords(&nodes, &["switch it up", "switch"]) {
            self.tap(button.cx, button.cy).await?;
        }
        Ok("Попросил AI DJ сменить вайб.".to_string())
    }

    async fn try_focus_input(&self) -> Result<bool> {
        let nodes = self.dump_ui().await?;
        if let Some(edit) = nodes
            .iter()
            .find(|node| node.class == "android.widget.EditText")
        {
            self.tap(edit.cx, edit.cy).await?;
            tokio::time::sleep(Duration::from_millis(250)).await;
            return Ok(true);
        }
        Ok(false)
    }

    async fn tap_dj_button(&self) -> Result<()> {
        let nodes = self.dump_ui().await?;
        let button = nodes
            .iter()
            .filter(|node| {
                node.clickable || !node.content_desc.is_empty() || !node.resource_id.is_empty()
            })
            .find(|node| {
                let desc = node.content_desc.to_lowercase();
                let id = node.resource_id.to_lowercase();
                let text = node.text.to_lowercase();
                id.contains("dj") || desc.contains("dj") || text == "dj"
            })
            .ok_or_else(|| anyhow!("Кнопка DJ не найдена в текущем UI"))?;
        self.tap(button.cx, button.cy).await
    }
}

fn find_button_by_keywords<'a>(nodes: &'a [UiNode], keys: &[&str]) -> Option<&'a UiNode> {
    nodes.iter().find(|node| {
        let desc = node.content_desc.to_lowercase();
        let text = node.text.to_lowercase();
        let id = node.resource_id.to_lowercase();
        keys.iter()
            .any(|key| desc.contains(key) || text.contains(key) || id.contains(key))
    })
}

fn parse_bounds_center(bounds: &str) -> Option<(i32, i32)> {
    let numbers: Vec<i32> = bounds
        .split(|ch: char| !ch.is_ascii_digit())
        .filter(|part| !part.is_empty())
        .filter_map(|part| part.parse().ok())
        .collect();
    if numbers.len() == 4 {
        Some(((numbers[0] + numbers[2]) / 2, (numbers[1] + numbers[3]) / 2))
    } else {
        None
    }
}

fn sanitize_ascii_prompt(value: &str) -> String {
    value
        .chars()
        .filter(|ch| {
            ch.is_ascii_alphanumeric() || *ch == ' ' || *ch == ',' || *ch == '.' || *ch == '-'
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(120)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{parse_bounds_center, sanitize_ascii_prompt};

    #[test]
    fn parses_bounds() {
        assert_eq!(parse_bounds_center("[10,20][30,40]"), Some((20, 30)));
        assert_eq!(parse_bounds_center("bad"), None);
    }

    #[test]
    fn sanitizes_prompt() {
        assert_eq!(
            sanitize_ascii_prompt("upbeat synthwave — для кодинга!"),
            "upbeat synthwave"
        );
        assert_eq!(sanitize_ascii_prompt("  jazz,   dinner  "), "jazz, dinner");
    }
}
