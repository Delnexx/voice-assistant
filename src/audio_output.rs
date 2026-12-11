use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::config::Config;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Debug)]
pub struct AudioDevice {
    pub name: String,
    pub adapter: String,
    pub friendly_id: String,
    pub is_default: bool,
}

pub fn list(cfg: &Config) -> Result<Vec<AudioDevice>> {
    let csv_path = cfg.temp_dir.join("svv_devices.csv");
    let _ = std::fs::remove_file(&csv_path);

    let mut command = Command::new(&cfg.soundvolumeview_bin);
    command.arg("/scomma").arg(&csv_path);
    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW);
    let status = command
        .status()
        .with_context(|| format!("failed to run {}", cfg.soundvolumeview_bin.display()))?;
    if !status.success() {
        bail!("SoundVolumeView exited with {status}");
    }

    let mut reader = csv::Reader::from_path(&csv_path)?;
    let headers = reader.headers()?.clone();
    let column = |name: &str| headers.iter().position(|header| header == name);
    let (name_col, type_col, dir_col, dev_col, def_col, defm_col, state_col, id_col) = (
        column("Name").context("Name column")?,
        column("Type").context("Type column")?,
        column("Direction").context("Direction column")?,
        column("Device Name").context("Device Name column")?,
        column("Default").context("Default column")?,
        column("Default Multimedia").context("Default Multimedia column")?,
        column("Device State").context("Device State column")?,
        column("Command-Line Friendly ID").context("Friendly ID column")?,
    );

    let mut devices = Vec::new();
    for record in reader.records() {
        let record = record?;
        let get = |index: usize| record.get(index).unwrap_or("").trim().to_string();
        if get(type_col) != "Device" || get(dir_col) != "Render" || get(state_col) != "Active" {
            continue;
        }
        let name = get(name_col);
        if name.is_empty() {
            continue;
        }
        let default = get(def_col) == "Render" || get(defm_col) == "Render";
        devices.push(AudioDevice {
            name,
            adapter: get(dev_col),
            friendly_id: get(id_col),
            is_default: default,
        });
    }

    Ok(devices)
}

fn device_line(index: usize, device: &AudioDevice) -> String {
    let default = if device.is_default { " [default]" } else { "" };
    let adapter = if device.adapter.is_empty() {
        String::new()
    } else {
        format!(" — {}", device.adapter)
    };
    format!(
        "{index}. {}{adapter}{default}\n   ID: {}",
        device.name, device.friendly_id
    )
}

pub fn list_text(cfg: &Config) -> Result<String> {
    let devices = list(cfg)?;
    if devices.is_empty() {
        return Ok("Устройства вывода не найдены.".to_string());
    }
    Ok(devices
        .iter()
        .enumerate()
        .map(|(index, device)| device_line(index + 1, device))
        .collect::<Vec<_>>()
        .join("\n"))
}

fn resolve(cfg: &Config, query: &str) -> Result<AudioDevice> {
    let query = query.trim();
    if query.is_empty() {
        bail!("не указано устройство вывода");
    }

    let lower = query.to_lowercase();
    let alias =
        if lower.contains("наушник") || lower.contains("headphone") || lower.contains("headset")
        {
            cfg.audio_headphones.clone()
        } else if lower.contains("колонк") || lower.contains("speaker") || lower.contains("динамик")
        {
            cfg.audio_speakers.clone()
        } else {
            None
        };
    let wanted = alias.unwrap_or_else(|| query.to_string());
    let needle = wanted.to_lowercase();

    let devices = list(cfg)?;
    if devices.is_empty() {
        bail!("устройства вывода не найдены");
    }

    if let Some(exact) = devices.iter().find(|device| {
        device.friendly_id.eq_ignore_ascii_case(&wanted)
            || device.name.eq_ignore_ascii_case(&wanted)
            || device.adapter.eq_ignore_ascii_case(&wanted)
    }) {
        return Ok(exact.clone());
    }

    let matches: Vec<&AudioDevice> = devices
        .iter()
        .filter(|device| {
            device.name.to_lowercase().contains(&needle)
                || device.adapter.to_lowercase().contains(&needle)
                || device.friendly_id.to_lowercase().contains(&needle)
        })
        .collect();

    match matches.len() {
        1 => Ok(matches[0].clone()),
        0 => bail!(
            "устройство «{query}» не найдено. Доступны:\n{}",
            list_text(cfg)?
        ),
        _ => {
            let names = matches
                .iter()
                .map(|device| format!("{} — {}", device.name, device.adapter))
                .collect::<Vec<_>>()
                .join("; ");
            bail!(
                "под «{query}» подходят несколько устройств: {names}. \
                 Уточни точное имя или задай AUDIO_DEVICE_HEADPHONES / AUDIO_DEVICE_SPEAKERS."
            )
        }
    }
}

fn process_name(target: &str) -> String {
    let target = target
        .trim()
        .trim_start_matches("app:")
        .trim()
        .to_lowercase();
    let mapped = match target.as_str() {
        "spotify" => "spotify.exe",
        "chrome" | "google chrome" => "chrome.exe",
        "firefox" => "firefox.exe",
        "edge" | "msedge" => "msedge.exe",
        "discord" => "discord.exe",
        "telegram" => "telegram.exe",
        "steam" => "steam.exe",
        "jarvis" | "джарвис" => "jarvis-rs.exe",
        _ => "",
    };
    if !mapped.is_empty() {
        mapped.to_string()
    } else if target.ends_with(".exe") {
        target
    } else {
        format!("{target}.exe")
    }
}

pub fn set(cfg: &Config, target: &str, device: &str) -> Result<String> {
    let device = resolve(cfg, device)?;
    let target = target.trim();
    let system = target.is_empty()
        || matches!(
            target.to_lowercase().as_str(),
            "system" | "all" | "система" | "везде" | "всё" | "все"
        );

    let mut command = Command::new(&cfg.soundvolumeview_bin);
    let label;
    if system {
        command.args(["/SetDefault", &device.friendly_id, "all"]);
        label = "всей системы".to_string();
    } else {
        let process = process_name(target);
        command.args(["/SetAppDefault", &device.friendly_id, "all", &process]);
        label = format!("приложения {process}");
    }

    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW);

    let output = command
        .output()
        .with_context(|| format!("failed to run {}", cfg.soundvolumeview_bin.display()))?;
    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr);
        bail!("SoundVolumeView: {}", error.trim());
    }

    Ok(format!(
        "Вывод для {label} переключён на «{}» ({}).",
        device.name, device.adapter
    ))
}

/// Blocking: `SoundVolumeView` runs synchronously. Call via
/// `tokio::task::spawn_blocking` when invoked from async code.
pub fn run(cfg: &Config, action: &str, target: &str, device: &str) -> Result<String> {
    match action {
        "list" => list_text(cfg),
        "set" => set(cfg, target, device),
        other => bail!("неизвестное действие audio_output: {other}"),
    }
}

#[cfg(test)]
mod tests {
    use super::process_name;

    #[test]
    fn maps_common_processes() {
        assert_eq!(process_name("spotify"), "spotify.exe");
        assert_eq!(process_name("app:chrome"), "chrome.exe");
        assert_eq!(process_name("Telegram.exe"), "telegram.exe");
        assert_eq!(process_name("someapp"), "someapp.exe");
    }
}
