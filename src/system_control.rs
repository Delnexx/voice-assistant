//! Windows system actions used by the model: brightness, power, system panels
//! and screenshots. Keyboard/mouse input lives in [`crate::input_control`].

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use base64::Engine;
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Power::SetSuspendState;
use windows::Win32::System::Shutdown::LockWorkStation;
use windows::Win32::UI::Shell::{
    FOLDERID_Pictures, KF_FLAG_DEFAULT, SHGetKnownFolderPath, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    HWND_BROADCAST, SC_MONITORPOWER, SW_SHOWNORMAL, SendMessageW, WM_SYSCOMMAND,
};
use windows::core::{PCWSTR, w};

use crate::vision::CaptureTarget;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn encode_powershell(script: &str) -> String {
    let mut bytes = Vec::with_capacity(script.len() * 2);
    for unit in script.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

async fn run_powershell(script: &str) -> Result<String> {
    let script = format!("$ProgressPreference='SilentlyContinue'; {script}");
    let encoded = encode_powershell(&script);
    let mut command = tokio::process::Command::new("powershell.exe");
    command.args([
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-OutputFormat",
        "Text",
        "-EncodedCommand",
        &encoded,
    ]);
    command.stdin(std::process::Stdio::null());
    command.stdout(std::process::Stdio::piped());
    command.stderr(std::process::Stdio::piped());
    command.kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW);

    let output = tokio::time::timeout(Duration::from_secs(10), command.output())
        .await
        .context("PowerShell не ответил за 10 секунд")?
        .context("не удалось запустить PowerShell")?;

    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();

    if stdout.contains("UNSUPPORTED") {
        bail!(
            "этот монитор не поддерживает регулировку яркости через Windows (обычно так у внешних мониторов)"
        );
    }
    if !output.status.success() {
        let details = if stderr.is_empty() { stdout } else { stderr };
        bail!("PowerShell: {}", shorten(&details, 300));
    }
    Ok(stdout)
}

fn clamp_brightness(value: i64) -> u8 {
    value.clamp(0, 100) as u8
}

fn parse_brightness_output(output: &str) -> Result<u8> {
    let value = output
        .lines()
        .filter_map(|line| line.trim().parse::<i64>().ok())
        .next()
        .context("Windows не вернула текущую яркость")?;
    Ok(clamp_brightness(value))
}

async fn set_brightness(value: u8) -> Result<()> {
    let script = format!(
        "$m = Get-CimInstance -Namespace root/wmi -ClassName WmiMonitorBrightnessMethods -ErrorAction SilentlyContinue | Select-Object -First 1; \
         if ($null -eq $m) {{ Write-Output 'UNSUPPORTED'; exit 2 }}; \
         Invoke-CimMethod -InputObject $m -MethodName WmiSetBrightness -Arguments @{{Timeout=1; Brightness={value}}} | Out-Null; \
         Write-Output 'OK'"
    );
    let output = run_powershell(&script).await?;
    if !output
        .lines()
        .any(|line| line.trim().eq_ignore_ascii_case("ok"))
    {
        bail!(
            "Windows не подтвердила изменение яркости: {}",
            shorten(&output, 200)
        );
    }
    Ok(())
}

/// Get, set or adjust the internal display brightness (0..100).
pub async fn brightness(action: &str, value: Option<i64>) -> Result<String> {
    match action {
        "get" => {
            let script = "$b = Get-CimInstance -Namespace root/wmi -ClassName WmiMonitorBrightness -ErrorAction SilentlyContinue | Select-Object -First 1; \
                          if ($null -eq $b) { Write-Output 'UNSUPPORTED'; exit 2 }; \
                          Write-Output $b.CurrentBrightness";
            let output = run_powershell(script).await?;
            let value = parse_brightness_output(&output)?;
            Ok(format!("Яркость экрана: {value}%."))
        }
        "set" => {
            let value = value
                .map(clamp_brightness)
                .context("нужно value: яркость 0..100")?;
            set_brightness(value).await?;
            Ok(format!("Яркость экрана: {value}%."))
        }
        "adjust" => {
            let delta = value.context("нужно value: на сколько изменить яркость")?;
            let script = "$b = Get-CimInstance -Namespace root/wmi -ClassName WmiMonitorBrightness -ErrorAction SilentlyContinue | Select-Object -First 1; \
                          if ($null -eq $b) { Write-Output 'UNSUPPORTED'; exit 2 }; \
                          Write-Output $b.CurrentBrightness";
            let current = parse_brightness_output(&run_powershell(script).await?)?;
            let target = clamp_brightness(current as i64 + delta);
            set_brightness(target).await?;
            Ok(format!(
                "Яркость экрана: {target}% (было {current}%, {delta:+})."
            ))
        }
        other => bail!("неизвестное действие яркости: {other}"),
    }
}

fn shell_open(target: &str) -> Result<()> {
    let target: Vec<u16> = target.encode_utf16().chain(std::iter::once(0)).collect();
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(target.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    let code = result.0 as isize;
    if code <= 32 {
        bail!("Windows не смогла открыть {target:?} (код {code})");
    }
    Ok(())
}

fn panel_target(panel: &str) -> Option<(&'static str, &'static str)> {
    match panel.trim().to_lowercase().as_str() {
        "" | "settings" | "настройки" => Some(("Параметры Windows", "ms-settings:")),
        "task_manager" | "taskmgr" | "диспетчерзадач" => {
            Some(("Диспетчер задач", "taskmgr.exe"))
        }
        "explorer" | "проводник" => Some(("Проводник", "explorer.exe")),
        "display" | "экран" => Some(("Параметры экрана", "ms-settings:display")),
        "sound" | "звук" => Some(("Параметры звука", "ms-settings:sound")),
        "network" | "сеть" => Some(("Параметры сети", "ms-settings:network")),
        "bluetooth" | "блютуз" => Some(("Bluetooth", "ms-settings:bluetooth")),
        "apps" | "приложения" => Some(("Приложения", "ms-settings:appsfeatures")),
        "startup" | "автозагрузка" => Some(("Автозагрузка", "ms-settings:startupapps")),
        "windows_update" | "обновления" => {
            Some(("Центр обновления", "ms-settings:windowsupdate"))
        }
        "power" | "питание" => Some(("Питание", "ms-settings:powersleep")),
        "about" | "о_системе" => Some(("О системе", "ms-settings:about")),
        "storage" | "хранилище" => Some(("Хранилище", "ms-settings:storagesense")),
        "control_panel" | "панельуправления" => {
            Some(("Панель управления", "control.exe"))
        }
        "device_manager" | "диспетчерустройств" => {
            Some(("Диспетчер устройств", "devmgmt.msc"))
        }
        "services" | "службы" => Some(("Службы", "services.msc")),
        "recycle_bin" | "корзина" => Some(("Корзина", "shell:RecycleBinFolder")),
        "downloads" | "загрузки" => Some(("Загрузки", "shell:Downloads")),
        "pictures" | "изображения" => Some(("Изображения", "shell:My Pictures")),
        "documents" | "документы" => Some(("Документы", "shell:Personal")),
        "screen_snip" | "ножницы" => Some(("Ножницы", "ms-screenclip:")),
        _ => None,
    }
}

/// Open a standard Windows panel or folder without a shell command line.
pub async fn open_panel(panel: &str) -> Result<String> {
    let (label, target) =
        panel_target(panel).ok_or_else(|| anyhow::anyhow!("неизвестная панель: {panel}"))?;
    shell_open(target)?;
    Ok(format!("Открыл: {label}."))
}

/// Lock, sleep, turn off the monitor or show the desktop.
pub async fn power(action: &str) -> Result<String> {
    match action {
        "lock" => {
            unsafe { LockWorkStation()? };
            Ok("Экран заблокирован.".to_string())
        }
        "sleep" => {
            // Wait for the spoken confirmation, then suspend off the async
            // runtime so the tool result is not delayed until resume.
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(1_200)).await;
                let result =
                    tokio::task::spawn_blocking(|| unsafe { SetSuspendState(false, false, false) })
                        .await;
                if !matches!(result, Ok(true)) {
                    eprintln!("system_control: SetSuspendState failed");
                }
            });
            Ok("Усыпляю ПК.".to_string())
        }
        "monitor_off" => {
            unsafe {
                SendMessageW(
                    HWND_BROADCAST,
                    WM_SYSCOMMAND,
                    Some(WPARAM(SC_MONITORPOWER as usize)),
                    Some(LPARAM(2)),
                );
            }
            Ok("Выключил монитор.".to_string())
        }
        "show_desktop" => crate::input_control::hotkey("win+d").await,
        other => bail!("неизвестное действие питания: {other}"),
    }
}

fn pictures_dir() -> Result<PathBuf> {
    unsafe {
        let path = SHGetKnownFolderPath(&FOLDERID_Pictures, KF_FLAG_DEFAULT, None)?;
        let text = path.to_string()?;
        CoTaskMemFree(Some(path.0.cast()));
        Ok(PathBuf::from(text))
    }
}

fn screenshots_dir() -> Result<PathBuf> {
    let base = pictures_dir().or_else(|_| {
        std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .map(|home| home.join("Pictures"))
            .context("не удалось определить папку Pictures")
    })?;
    Ok(base.join("JARVIS Screenshots"))
}

fn screenshot_path(dir: &Path) -> PathBuf {
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let mut path = dir.join(format!("jarvis-{stamp}.png"));
    let mut suffix = 1;
    while path.exists() {
        path = dir.join(format!("jarvis-{stamp}-{suffix}.png"));
        suffix += 1;
    }
    path
}

async fn capture_to_file(target: CaptureTarget, label: &str) -> Result<String> {
    let path = screenshot_path(&screenshots_dir()?);
    let (width, height, title) = crate::vision::save_png(target, path.clone()).await?;
    let _ = crate::pc_control::write_clipboard(&path.display().to_string()).await;
    let title = if title.trim().is_empty() {
        String::new()
    } else {
        format!(" ({})", shorten(&title, 80))
    };
    Ok(format!(
        "Скриншот {label}{title}: {} ({width}×{height}). Путь скопирован в буфер обмена.",
        path.display()
    ))
}

/// Save a screenshot to Pictures / JARVIS Screenshots, or open the Snipping Tool.
pub async fn screenshot(mode: &str) -> Result<String> {
    match mode.trim().to_lowercase().as_str() {
        "" | "full" | "screen" | "экран" => {
            capture_to_file(CaptureTarget::Screen, "экрана").await
        }
        "window" | "окно" => capture_to_file(CaptureTarget::ActiveWindow, "окна").await,
        "snip" | "ножницы" => {
            shell_open("ms-screenclip:")?;
            Ok("Открыл «Ножницы». Выделите область на экране.".to_string())
        }
        other => bail!("неизвестный режим скриншота: {other}"),
    }
}

fn shorten(text: &str, max: usize) -> String {
    let mut out: String = text.chars().take(max).collect();
    if text.chars().count() > max {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn powershell_encoding_round_trips() {
        let script = "Write-Output 'Привет'";
        let encoded = encode_powershell(script);
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .unwrap();
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|chunk| u16::from_le_bytes([chunk[0], chunk[1]]))
            .collect();
        assert_eq!(String::from_utf16(&units).unwrap(), script);
    }

    #[test]
    fn parses_brightness_output() {
        assert_eq!(parse_brightness_output("42\r\n").unwrap(), 42);
        assert_eq!(parse_brightness_output(" 7 ").unwrap(), 7);
        assert_eq!(parse_brightness_output("150").unwrap(), 100);
        assert!(parse_brightness_output("no value").is_err());
        assert_eq!(clamp_brightness(-5), 0);
        assert_eq!(clamp_brightness(150), 100);
    }

    #[test]
    fn maps_panels() {
        assert_eq!(panel_target("task_manager").unwrap().1, "taskmgr.exe");
        assert_eq!(panel_target("display").unwrap().1, "ms-settings:display");
        assert_eq!(panel_target("screen_snip").unwrap().1, "ms-screenclip:");
        assert!(panel_target("hyper").is_none());
    }

    #[test]
    fn screenshot_name_is_png() {
        let path = screenshot_path(&std::env::temp_dir());
        assert_eq!(path.extension().and_then(|ext| ext.to_str()), Some("png"));
        assert!(
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("jarvis-"))
        );
    }
}
