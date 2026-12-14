use std::process::Command;
use std::sync::{Mutex, MutexGuard};

use anyhow::{Context, Result, bail};

use crate::config::Config;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// SoundVolumeView is a GUI helper that opens an error dialog on file
/// contention. Serialize every invocation so the app never runs two copies
/// against the same CSV/temp file during startup or a volume drag.
static SVV_LOCK: Mutex<()> = Mutex::new(());

fn svv_lock() -> MutexGuard<'static, ()> {
    SVV_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn run_svv(cfg: &Config, args: &[&str]) -> Result<()> {
    let _guard = svv_lock();
    let mut command = Command::new(&cfg.soundvolumeview_bin);
    command.args(args);
    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW);
    let output = command
        .output()
        .with_context(|| format!("failed to run {}", cfg.soundvolumeview_bin.display()))?;
    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr);
        bail!("SoundVolumeView: {}", error.trim());
    }
    Ok(())
}

#[derive(Clone, Debug)]
pub struct AudioDevice {
    pub name: String,
    pub adapter: String,
    pub friendly_id: String,
    pub is_default: bool,
    pub volume_percent: u8,
}

pub fn list(cfg: &Config) -> Result<Vec<AudioDevice>> {
    let _guard = svv_lock();
    let csv_path = cfg
        .temp_dir
        .join(format!("svv_devices_{}.csv", std::process::id()));
    let _ = std::fs::remove_file(&csv_path);

    let mut command = Command::new(&cfg.soundvolumeview_bin);
    command.arg("/scomma").arg(&csv_path);
    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW);
    let status = command.status().map_err(|err| {
        anyhow::anyhow!(
            "failed to run {}: {err}. Set SOUNDVOLUMEVIEW_BIN to the full path of SoundVolumeView.exe",
            cfg.soundvolumeview_bin.display()
        )
    })?;
    if !status.success() {
        bail!(
            "SoundVolumeView exited with {status}. Check SOUNDVOLUMEVIEW_BIN={}",
            cfg.soundvolumeview_bin.display()
        );
    }

    let mut reader = csv::Reader::from_path(&csv_path)?;
    let headers = reader.headers()?.clone();
    let column = |name: &str| headers.iter().position(|header| header == name);
    let (name_col, type_col, dir_col, dev_col, def_col, defm_col, state_col, id_col, volume_col) = (
        column("Name").context("Name column")?,
        column("Type").context("Type column")?,
        column("Direction").context("Direction column")?,
        column("Device Name").context("Device Name column")?,
        column("Default").context("Default column")?,
        column("Default Multimedia").context("Default Multimedia column")?,
        column("Device State").context("Device State column")?,
        column("Command-Line Friendly ID").context("Friendly ID column")?,
        column("Volume Percent").context("Volume Percent column")?,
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
            volume_percent: parse_volume_percent(&get(volume_col)),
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DeviceClass {
    Headphones,
    Speakers,
}

fn classify_device_query(query: &str) -> Option<DeviceClass> {
    let lower = query.to_lowercase().replace('ё', "е");
    let has_word = |word: &str| {
        lower
            .split(|ch: char| !ch.is_alphanumeric())
            .any(|token| token == word)
    };
    if lower.contains("наушник")
        || lower.contains("гарнитур")
        || lower.contains("headphone")
        || lower.contains("headset")
        || lower.contains("earphone")
        || has_word("уши")
        || has_word("ухо")
    {
        Some(DeviceClass::Headphones)
    } else if lower.contains("колонк") || lower.contains("динамик") || lower.contains("speaker")
    {
        Some(DeviceClass::Speakers)
    } else {
        None
    }
}

/// Ordered hints from `AUDIO_DEVICE_HEADPHONES` / `AUDIO_DEVICE_SPEAKERS`.
/// Commas and semicolons both work, e.g. `BrandA,Realtek`.
fn split_device_hints(raw: &str) -> Vec<String> {
    raw.split([',', ';'])
        .map(|hint| hint.trim().to_lowercase().replace('ё', "е"))
        .filter(|hint| !hint.is_empty())
        .collect()
}

fn device_needles(query: &str, alias: Option<&str>) -> Vec<String> {
    if let Some(alias) = alias {
        let hints = split_device_hints(alias);
        if !hints.is_empty() {
            return hints;
        }
    }
    match classify_device_query(query) {
        Some(DeviceClass::Headphones) => {
            ["гарнитур", "headset", "earphone", "headphone", "наушник"]
                .into_iter()
                .map(str::to_string)
                .collect()
        }
        Some(DeviceClass::Speakers) => ["speaker", "динамик", "колонк"]
            .into_iter()
            .map(str::to_string)
            .collect(),
        None => vec![query.to_lowercase().replace('ё', "е")],
    }
}

fn device_matches(device: &AudioDevice, needles: &[String]) -> bool {
    let name = device.name.to_lowercase();
    let adapter = device.adapter.to_lowercase();
    let id = device.friendly_id.to_lowercase();
    needles
        .iter()
        .any(|needle| name.contains(needle) || adapter.contains(needle) || id.contains(needle))
}

/// Ordered `.env` hints disambiguate devices of the same class. The first
/// unique match wins; if a hint still matches several devices, keep the
/// ambiguity error instead of routing audio to a random output.
fn preferred_match<'a>(matches: &[&'a AudioDevice], needles: &[String]) -> Option<&'a AudioDevice> {
    for needle in needles {
        let mut found = matches
            .iter()
            .copied()
            .filter(|device| device_matches(device, std::slice::from_ref(needle)));
        if let Some(first) = found.next()
            && found.next().is_none()
        {
            return Some(first);
        }
    }
    None
}

fn resolve(cfg: &Config, query: &str) -> Result<AudioDevice> {
    let query = query.trim();
    if query.is_empty() {
        bail!("не указано устройство вывода");
    }

    let alias = match classify_device_query(query) {
        Some(DeviceClass::Headphones) => cfg.audio_headphones.as_deref(),
        Some(DeviceClass::Speakers) => cfg.audio_speakers.as_deref(),
        None => None,
    };
    let hints = alias.map(split_device_hints).unwrap_or_default();
    let normalized_query = query.to_lowercase().replace('ё', "е");

    let devices = list(cfg)?;
    if devices.is_empty() {
        bail!("устройства вывода не найдены");
    }

    for hint in &hints {
        let exact: Vec<&AudioDevice> = devices
            .iter()
            .filter(|device| {
                device.friendly_id.eq_ignore_ascii_case(hint)
                    || device.name.eq_ignore_ascii_case(hint)
                    || device.adapter.eq_ignore_ascii_case(hint)
            })
            .collect();
        if exact.len() == 1 {
            return Ok(exact[0].clone());
        }
    }
    let exact: Vec<&AudioDevice> = devices
        .iter()
        .filter(|device| {
            device.friendly_id.eq_ignore_ascii_case(query)
                || device.name.eq_ignore_ascii_case(query)
                || device.adapter.eq_ignore_ascii_case(query)
        })
        .collect();
    if exact.len() == 1 {
        return Ok(exact[0].clone());
    }

    let needles = if hints.is_empty() {
        device_needles(query, None)
    } else {
        hints.clone()
    };
    let matches: Vec<&AudioDevice> = devices
        .iter()
        .filter(|device| device_matches(device, &needles))
        .collect();

    match matches.len() {
        1 => Ok(matches[0].clone()),
        0 => bail!(
            "устройство «{query}» не найдено. Доступны:\n{}",
            list_text(cfg)?
        ),
        _ => {
            // Only explicit ordered hints may break a same-class tie.
            if !hints.is_empty()
                && let Some(preferred) = preferred_match(&matches, &needles)
            {
                return Ok(preferred.clone());
            }
            let names = matches
                .iter()
                .map(|device| format!("{} — {}", device.name, device.adapter))
                .collect::<Vec<_>>()
                .join("; ");
            let env_hint = if classify_device_query(&normalized_query).is_some() {
                " or set AUDIO_DEVICE_HEADPHONES / AUDIO_DEVICE_SPEAKERS with ordered hints"
            } else {
                ""
            };
            bail!(
                "под «{query}» подходят несколько устройств: {names}. \
                 Уточни точное имя{env_hint}."
            )
        }
    }
}

fn parse_volume_percent(raw: &str) -> u8 {
    raw.trim()
        .trim_end_matches('%')
        .trim()
        .parse::<f32>()
        .ok()
        .filter(|value| value.is_finite())
        .map(|value| value.round().clamp(0.0, 100.0) as u8)
        .unwrap_or(0)
}

fn clamp_volume_percent(value: i64) -> u8 {
    value.clamp(0, 100) as u8
}

fn is_default_query(query: &str) -> bool {
    matches!(
        query.to_lowercase().as_str(),
        "" | "default" | "system" | "all" | "система" | "по умолчанию" | "все"
    )
}

fn is_assistant_target(target: &str) -> bool {
    matches!(
        target.trim().to_lowercase().as_str(),
        "jarvis" | "assistant" | "tts" | "voice" | "джарвис" | "ассистент" | "голос"
    )
}

fn default_device(cfg: &Config) -> Result<AudioDevice> {
    let devices = list(cfg)?;
    let index = devices
        .iter()
        .position(|device| device.is_default)
        .or_else(|| (!devices.is_empty()).then_some(0))
        .context("устройства вывода не найдены")?;
    Ok(devices[index].clone())
}

pub fn get_volume(cfg: &Config, device: Option<&str>) -> Result<u8> {
    let device = match device.map(str::trim).filter(|query| !query.is_empty()) {
        Some(query) if !is_default_query(query) => resolve(cfg, query)?,
        _ => default_device(cfg)?,
    };
    Ok(device.volume_percent)
}

pub fn set_volume(cfg: &Config, target: &str, device: Option<&str>, percent: u8) -> Result<String> {
    let percent = percent.min(100);
    if is_assistant_target(target) {
        crate::tts::set_volume(percent as f32 / 100.0);
        return Ok(format!("Громкость JARVIS: {percent}%."));
    }

    let device = match device.map(str::trim).filter(|query| !query.is_empty()) {
        Some(query) if !is_default_query(query) => resolve(cfg, query)?,
        _ => default_device(cfg)?,
    };
    {
        let _guard = svv_lock();
        let mut command = Command::new(&cfg.soundvolumeview_bin);
        command.args(["/SetVolume", &device.friendly_id, &percent.to_string()]);
        #[cfg(windows)]
        command.creation_flags(CREATE_NO_WINDOW);
        let output = command
            .output()
            .with_context(|| format!("failed to run {}", cfg.soundvolumeview_bin.display()))?;
        if !output.status.success() {
            let error = String::from_utf8_lossy(&output.stderr);
            bail!("SoundVolumeView: {}", error.trim());
        }
    }

    let actual = get_volume(cfg, Some(&device.friendly_id)).unwrap_or(percent);
    Ok(format!("Громкость «{}»: {actual}%.", device.name))
}

fn is_system_target(target: &str) -> bool {
    target.trim().is_empty()
        || matches!(
            target.to_lowercase().as_str(),
            "system" | "all" | "система" | "везде" | "всё" | "все"
        )
}

/// Resolve the SoundVolumeView item id for a device or application target.
/// Returns `(item_id, human_label, is_system)`.
fn volume_target(
    cfg: &Config,
    target: &str,
    device: Option<&str>,
) -> Result<(String, String, bool)> {
    if is_system_target(target) {
        let device = match device.map(str::trim).filter(|query| !query.is_empty()) {
            Some(query) if !is_default_query(query) => resolve(cfg, query)?,
            _ => default_device(cfg)?,
        };
        return Ok((device.friendly_id, device.name, true));
    }

    let process = process_name(target);
    Ok((process.clone(), process, false))
}

fn clamp_delta(value: i64) -> i64 {
    value.clamp(-100, 100)
}

pub fn set_mute(cfg: &Config, action: &str, target: &str, device: Option<&str>) -> Result<String> {
    if is_assistant_target(target) {
        bail!(
            "для голоса JARVIS используйте audio_output(action=volume, target=jarvis, value=0..100)"
        );
    }

    let (item, label, _) = volume_target(cfg, target, device)?;
    let flag = match action {
        "mute" => "/Mute",
        "unmute" => "/Unmute",
        "toggle_mute" => "/Switch",
        other => bail!("неизвестное действие mute: {other}"),
    };
    run_svv(cfg, &[flag, &item])?;

    let verb = match action {
        "mute" => "Выключил звук",
        "unmute" => "Включил звук",
        _ => "Переключил звук",
    };
    Ok(format!("{verb}: {label}."))
}

pub fn adjust_volume(
    cfg: &Config,
    target: &str,
    device: Option<&str>,
    delta: i64,
) -> Result<String> {
    let delta = clamp_delta(delta);
    if is_assistant_target(target) {
        let current = (crate::tts::volume() * 100.0).round() as i64;
        let value = (current + delta).clamp(0, 100);
        crate::tts::set_volume(value as f32 / 100.0);
        return Ok(format!("Громкость JARVIS: {value}%."));
    }

    let (item, label, system) = volume_target(cfg, target, device)?;
    run_svv(cfg, &["/ChangeVolume", &item, &delta.to_string()])?;
    if system {
        let actual = get_volume(cfg, Some(&item)).unwrap_or(0);
        Ok(format!("Громкость «{label}»: {actual}% ({delta:+})."))
    } else {
        Ok(format!("Громкость {label} изменена на {delta:+}%."))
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

    let _guard = svv_lock();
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

    // The default render device changed: let the wake loopback and TTS sink
    // rebuild lazily on their own threads.
    crate::audio::mark_output_route_changed();

    Ok(format!(
        "Вывод для {label} переключён на «{}» ({}).",
        device.name, device.adapter
    ))
}

/// Blocking: `SoundVolumeView` runs synchronously. Call via
/// `tokio::task::spawn_blocking` when invoked from async code.
pub fn run(
    cfg: &Config,
    action: &str,
    target: &str,
    device: &str,
    value: Option<i64>,
) -> Result<String> {
    let device = (!device.trim().is_empty()).then_some(device);
    let percent = value.map(clamp_volume_percent);
    match action {
        "list" => list_text(cfg),
        "set" => set(cfg, target, device.unwrap_or("")),
        "get_volume" => Ok(format!("Громкость вывода: {}%.", get_volume(cfg, device)?)),
        "volume" => match percent {
            Some(percent) => set_volume(cfg, target, device, percent),
            None if is_assistant_target(target) => Ok(format!(
                "Громкость JARVIS: {}%.",
                (crate::tts::volume() * 100.0).round() as u8
            )),
            None => Ok(format!("Громкость вывода: {}%.", get_volume(cfg, device)?)),
        },
        "mute" | "unmute" | "toggle_mute" => set_mute(cfg, action, target, device),
        "adjust" => {
            let delta = value.context("adjust требует value: например -10 или 10")?;
            adjust_volume(cfg, target, device, delta)
        }
        other => bail!("неизвестное действие audio_output: {other}"),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        AudioDevice, DeviceClass, clamp_delta, clamp_volume_percent, classify_device_query,
        device_matches, device_needles, is_assistant_target, is_default_query,
        parse_volume_percent, preferred_match, process_name, split_device_hints,
    };

    fn device(name: &str, adapter: &str) -> AudioDevice {
        AudioDevice {
            name: name.to_string(),
            adapter: adapter.to_string(),
            friendly_id: format!("{{0.0.0.00000000}}.{name}"),
            is_default: false,
            volume_percent: 0,
        }
    }

    #[test]
    fn clamps_relative_volume_delta() {
        assert_eq!(clamp_delta(-500), -100);
        assert_eq!(clamp_delta(-10), -10);
        assert_eq!(clamp_delta(0), 0);
        assert_eq!(clamp_delta(10), 10);
        assert_eq!(clamp_delta(500), 100);
    }

    #[test]
    fn parses_and_clamps_device_volume_percent() {
        assert_eq!(parse_volume_percent(" 42.4% "), 42);
        assert_eq!(parse_volume_percent("100%"), 100);
        assert_eq!(parse_volume_percent("-5"), 0);
        assert_eq!(parse_volume_percent("150"), 100);
        assert_eq!(parse_volume_percent("bad"), 0);
        assert_eq!(clamp_volume_percent(-5), 0);
        assert_eq!(clamp_volume_percent(42), 42);
        assert_eq!(clamp_volume_percent(150), 100);
        assert!(is_default_query("system"));
        assert!(is_default_query("по умолчанию"));
        assert!(is_assistant_target("JARVIS"));
        assert!(is_assistant_target("голос"));
        assert!(!is_assistant_target("spotify"));
    }

    #[test]
    fn maps_common_processes() {
        assert_eq!(process_name("spotify"), "spotify.exe");
        assert_eq!(process_name("app:chrome"), "chrome.exe");
        assert_eq!(process_name("Telegram.exe"), "telegram.exe");
        assert_eq!(process_name("someapp"), "someapp.exe");
    }

    #[test]
    fn maps_russian_device_words_to_windows_keywords() {
        assert_eq!(
            classify_device_query("переведи звук на колонки"),
            Some(DeviceClass::Speakers)
        );
        assert_eq!(
            classify_device_query("переключи на динамики"),
            Some(DeviceClass::Speakers)
        );
        assert_eq!(
            classify_device_query("включи наушники"),
            Some(DeviceClass::Headphones)
        );
        assert_eq!(
            classify_device_query("выведи звук в уши"),
            Some(DeviceClass::Headphones)
        );
        assert_eq!(
            classify_device_query("надень гарнитуру"),
            Some(DeviceClass::Headphones)
        );
        assert_eq!(
            classify_device_query("Speakers (Realtek)"),
            Some(DeviceClass::Speakers)
        );
        assert_eq!(classify_device_query("Realtek Digital Output"), None);

        let speakers = device("Speakers (Realtek(R) Audio)", "Realtek");
        let headphones = device("Headphones (Realtek(R) Audio)", "Realtek");
        let garnitura = device("Headset Earphone (USB Audio)", "USB Audio");
        assert!(device_matches(
            &speakers,
            &device_needles("переведи звук на колонки", None)
        ));
        assert!(device_matches(
            &headphones,
            &device_needles("переведи на наушники", None)
        ));
        assert!(device_matches(
            &garnitura,
            &device_needles("надень гарнитуру", None)
        ));
        assert!(!device_matches(
            &headphones,
            &device_needles("колонки", None)
        ));
    }

    #[test]
    fn ordered_env_hints_disambiguate_same_class_devices() {
        assert_eq!(
            split_device_hints(" BrandA, realtek ; USB "),
            ["branda", "realtek", "usb"]
        );
        assert_eq!(
            device_needles("колонки", Some("BrandA;Realtek")),
            ["branda", "realtek"]
        );
        let brand = device("Speakers", "BrandA");
        let usb = device("Speakers", "USB Audio Device");
        let matches = [&brand, &usb];
        let hints = split_device_hints("brandA,realtek");
        let preferred = preferred_match(&matches, &hints).expect("ordered hint preference");
        assert_eq!(preferred.name, "Speakers");
        assert_eq!(preferred.adapter, "BrandA");

        let headphones = device("Headset Earphone", "USB Audio");
        assert!(device_matches(
            &headphones,
            &device_needles("гарнитура", Some("headset"))
        ));
    }
}
