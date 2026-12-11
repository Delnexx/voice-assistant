//! Windows PC control: installed-app discovery, windows, clipboard and system info.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use sysinfo::{Disks, System};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, HWND, LPARAM, WPARAM,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ,
    RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GWL_EXSTYLE, GetForegroundWindow, GetWindowLongW, GetWindowTextLengthW,
    GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible, PostMessageW, SW_MAXIMIZE,
    SW_MINIMIZE, SW_RESTORE, SetForegroundWindow, ShowWindow, WM_CLOSE, WS_EX_TOOLWINDOW,
};
use windows::core::{BOOL, PCWSTR, PWSTR};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppSource {
    Configured,
    Registry,
    StartMenu,
}

impl AppSource {
    pub fn label(self) -> &'static str {
        match self {
            AppSource::Configured => "apps.json",
            AppSource::Registry => "реестр",
            AppSource::StartMenu => "меню Пуск",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppEntry {
    pub name: String,
    pub target: String,
    pub source: AppSource,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowInfo {
    pub title: String,
    pub process: String,
}

#[derive(Debug, Clone)]
pub enum WindowActionOutcome {
    Done(WindowInfo),
    Ambiguous(Vec<WindowInfo>),
    NotFound,
}

#[derive(Debug, Clone)]
pub struct DiskInfo {
    pub mount_point: String,
    pub total_bytes: u64,
    pub free_bytes: u64,
}

#[derive(Debug, Clone)]
pub struct ProcessInfo {
    pub name: String,
    pub memory_bytes: u64,
    pub cpu_percent: f32,
}

#[derive(Debug, Clone)]
pub struct SystemSnapshot {
    pub cpu_percent: f32,
    pub cores: usize,
    pub ram_used_bytes: u64,
    pub ram_total_bytes: u64,
    pub disks: Vec<DiskInfo>,
    pub top_memory: Vec<ProcessInfo>,
    pub top_cpu: Vec<ProcessInfo>,
}

pub fn normalize_for_match(text: &str) -> String {
    let mut out = String::new();
    for ch in text.to_lowercase().replace('ё', "е").chars() {
        if ch.is_alphanumeric() {
            out.push(ch);
        } else if !out.ends_with(' ') {
            out.push(' ');
        }
    }
    out.trim().to_string()
}

fn normalize_app_name(name: &str) -> String {
    let name = Path::new(name)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or(name);
    normalize_for_match(name)
}

fn levenshtein(a: &str, b: &str) -> usize {
    let a = a.chars().collect::<Vec<_>>();
    let b = b.chars().collect::<Vec<_>>();
    let mut previous = (0..=b.len()).collect::<Vec<_>>();
    let mut current = vec![0usize; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        current[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            current[j + 1] = (previous[j] + cost)
                .min(previous[j + 1] + 1)
                .min(current[j] + 1);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[b.len()]
}

fn app_score(query: &str, candidate: &str) -> Option<u32> {
    if query.is_empty() || candidate.is_empty() {
        return None;
    }
    if candidate == query {
        return Some(0);
    }
    let diff = candidate.chars().count().abs_diff(query.chars().count()) as u32;
    if candidate.starts_with(query) {
        return Some(5 + diff);
    }
    if candidate.contains(query) {
        return Some(20 + diff);
    }
    if query.contains(candidate) {
        return Some(40 + diff);
    }
    if query.split_whitespace().all(|token| {
        candidate
            .split_whitespace()
            .any(|word| word.starts_with(token))
    }) {
        return Some(60);
    }
    if query.chars().count() >= 3 {
        let distance = levenshtein(query, candidate);
        if distance <= 2 {
            return Some(100 + distance as u32);
        }
    }
    None
}

fn rank_apps(query: &str, apps: &[AppEntry]) -> Vec<AppEntry> {
    let query = normalize_for_match(query);
    let mut scored: Vec<(u32, usize, AppEntry)> = apps
        .iter()
        .filter_map(|app| {
            app_score(&query, &normalize_app_name(&app.name))
                .map(|score| (score, app.name.chars().count(), app.clone()))
        })
        .collect();
    scored.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then(a.1.cmp(&b.1))
            .then(a.2.name.cmp(&b.2.name))
    });
    scored.into_iter().map(|(_, _, app)| app).collect()
}

fn dedup_entries(entries: Vec<AppEntry>) -> Vec<AppEntry> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for entry in entries {
        let key = normalize_app_name(&entry.name);
        if key.is_empty() || !seen.insert(key) {
            continue;
        }
        out.push(entry);
        if out.len() >= 1_500 {
            break;
        }
    }
    out
}

fn start_menu_entries() -> Vec<AppEntry> {
    let roots = [
        std::env::var_os("ProgramData")
            .map(|base| PathBuf::from(base).join("Microsoft/Windows/Start Menu/Programs")),
        std::env::var_os("APPDATA")
            .map(|base| PathBuf::from(base).join("Microsoft/Windows/Start Menu/Programs")),
    ];
    let mut out = Vec::new();
    for root in roots.into_iter().flatten() {
        walk_shortcuts(&root, 0, &mut out);
    }
    out
}

fn walk_shortcuts(dir: &Path, depth: usize, out: &mut Vec<AppEntry>) {
    if depth > 6 || out.len() >= 1_500 || !dir.is_dir() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk_shortcuts(&path, depth + 1, out);
        } else if path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk"))
        {
            let Some(name) = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .map(str::trim)
                .filter(|name| !name.is_empty())
            else {
                continue;
            };
            out.push(AppEntry {
                name: name.to_string(),
                target: path.to_string_lossy().to_string(),
                source: AppSource::StartMenu,
            });
        }
    }
}

fn registry_entries(root: HKEY, subkey: &str) -> Vec<AppEntry> {
    let mut out = Vec::new();
    let wide: Vec<u16> = subkey.encode_utf16().chain(Some(0)).collect();
    let mut key = HKEY::default();
    if unsafe { RegOpenKeyExW(root, PCWSTR(wide.as_ptr()), Some(0), KEY_READ, &mut key) }
        != ERROR_SUCCESS
    {
        return out;
    }

    let mut index = 0u32;
    loop {
        let mut name = [0u16; 512];
        let mut len = name.len() as u32;
        let status = unsafe {
            RegEnumKeyExW(
                key,
                index,
                Some(PWSTR(name.as_mut_ptr())),
                &mut len,
                None,
                None,
                None,
                None,
            )
        };
        if status == ERROR_NO_MORE_ITEMS || status != ERROR_SUCCESS {
            break;
        }
        index += 1;
        let key_name = String::from_utf16_lossy(&name[..len as usize]);
        let full = format!("{subkey}\\{key_name}");
        let full_wide: Vec<u16> = full.encode_utf16().chain(Some(0)).collect();
        let mut buffer = [0u16; 1_024];
        let mut size = (buffer.len() * 2) as u32;
        let status = unsafe {
            RegGetValueW(
                root,
                PCWSTR(full_wide.as_ptr()),
                PCWSTR(std::ptr::null()),
                RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ,
                None,
                Some(buffer.as_mut_ptr().cast()),
                Some(&mut size),
            )
        };
        if status != ERROR_SUCCESS {
            continue;
        }
        let used = (size as usize / 2).min(buffer.len());
        let target = String::from_utf16_lossy(&buffer[..used])
            .trim_end_matches('\0')
            .trim()
            .to_string();
        if target.is_empty() {
            continue;
        }
        let name = Path::new(&key_name)
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or(&key_name)
            .to_string();
        out.push(AppEntry {
            name,
            target,
            source: AppSource::Registry,
        });
    }
    let _ = unsafe { RegCloseKey(key) };
    out
}

fn discover_all(configured: Vec<AppEntry>) -> Vec<AppEntry> {
    let mut entries = configured;
    entries.extend(registry_entries(
        HKEY_LOCAL_MACHINE,
        "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\App Paths",
    ));
    entries.extend(registry_entries(
        HKEY_CURRENT_USER,
        "Software\\Microsoft\\Windows\\CurrentVersion\\App Paths",
    ));
    entries.extend(start_menu_entries());
    dedup_entries(entries)
}

fn list_apps(apps: &[AppEntry]) -> String {
    if apps.is_empty() {
        return "Приложения не найдены.".to_string();
    }
    let mut names: Vec<&str> = apps.iter().map(|app| app.name.as_str()).collect();
    names.sort_by_key(|name| name.to_lowercase());
    names.truncate(60);
    format!("Приложения: {}", names.join(", "))
}

fn no_match_message(query: &str, apps: &[AppEntry]) -> String {
    let mut names: Vec<&str> = apps.iter().map(|app| app.name.as_str()).collect();
    names.sort_by_key(|name| name.to_lowercase());
    names.truncate(20);
    if names.is_empty() {
        format!("Не нашёл «{query}»: список приложений пуст.")
    } else {
        format!(
            "Не нашёл «{query}». Доступные приложения: {}",
            names.join(", ")
        )
    }
}

pub async fn open_app(query: &str, configured: Vec<AppEntry>) -> Result<String> {
    let query = query.trim().to_string();
    let apps = tokio::task::spawn_blocking(move || discover_all(configured))
        .await
        .map_err(|err| anyhow!("app discovery task: {err}"))?;

    if query.is_empty()
        || matches!(
            query.to_lowercase().as_str(),
            "list" | "список" | "какие приложения"
        )
    {
        return Ok(list_apps(&apps));
    }

    let ranked = rank_apps(&query, &apps);
    if ranked.is_empty() {
        return Ok(no_match_message(&query, &apps));
    }
    let exact = normalize_for_match(&query);
    let exact_matches: Vec<&AppEntry> = ranked
        .iter()
        .filter(|app| normalize_app_name(&app.name) == exact)
        .collect();
    let chosen = if exact_matches.len() == 1 {
        Some(exact_matches[0].clone())
    } else if ranked.len() == 1 {
        Some(ranked[0].clone())
    } else {
        None
    };

    if let Some(app) = chosen {
        launch(&app).await?;
        return Ok(format!(
            "Открыл {} (источник: {}).",
            app.name,
            app.source.label()
        ));
    }

    let mut names: Vec<String> = ranked.iter().take(8).map(|app| app.name.clone()).collect();
    names.dedup();
    Ok(format!(
        "Уточни, какое приложение открыть: {}",
        names.join(", ")
    ))
}

async fn launch(app: &AppEntry) -> Result<()> {
    let mut command = tokio::process::Command::new("cmd");
    command.args(["/C", "start", "", app.target.as_str()]);
    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW);
    command.spawn().context("failed to start process")?;
    Ok(())
}

// ---- windows ----------------------------------------------------------

fn window_title(hwnd: HWND) -> String {
    let len = unsafe { GetWindowTextLengthW(hwnd) }.max(0) as usize;
    let mut buffer = vec![0u16; len + 1];
    let copied = unsafe { GetWindowTextW(hwnd, &mut buffer) }.max(0) as usize;
    String::from_utf16_lossy(&buffer[..copied])
}

fn window_process(hwnd: HWND) -> String {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid == 0 {
        return String::new();
    }
    let Ok(handle) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }) else {
        return String::new();
    };
    let mut buffer = vec![0u16; 1_024];
    let mut size = buffer.len() as u32;
    let result = unsafe {
        QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &mut size,
        )
    };
    let _ = unsafe { CloseHandle(handle) };
    if result.is_err() {
        return String::new();
    }
    let path = String::from_utf16_lossy(&buffer[..size as usize]);
    Path::new(&path)
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or(path)
}

unsafe extern "system" fn enum_window(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let windows = unsafe { &mut *(lparam.0 as *mut Vec<(HWND, WindowInfo)>) };
    if windows.len() >= 200 {
        return BOOL(0);
    }
    if unsafe { IsWindowVisible(hwnd).as_bool() } {
        let ex_style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
        if ex_style & WS_EX_TOOLWINDOW.0 == 0 {
            let title = window_title(hwnd);
            if !title.trim().is_empty() {
                windows.push((
                    hwnd,
                    WindowInfo {
                        title,
                        process: window_process(hwnd),
                    },
                ));
            }
        }
    }
    BOOL(1)
}

fn enumerate_windows() -> Result<Vec<(HWND, WindowInfo)>> {
    let mut windows = Vec::new();
    unsafe {
        EnumWindows(Some(enum_window), LPARAM(&mut windows as *mut _ as isize))?;
    }
    Ok(windows)
}

fn active_window_blocking() -> Result<WindowInfo> {
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.0.is_null() {
        bail!("нет активного окна");
    }
    let title = window_title(hwnd);
    let process = window_process(hwnd);
    if title.trim().is_empty() && process.is_empty() {
        bail!("не удалось определить активное окно");
    }
    Ok(WindowInfo {
        title: if title.trim().is_empty() {
            "(без заголовка)".to_string()
        } else {
            title
        },
        process,
    })
}

pub async fn active_window() -> Result<WindowInfo> {
    tokio::task::spawn_blocking(active_window_blocking)
        .await
        .map_err(|err| anyhow!("active window task: {err}"))?
}

pub async fn list_windows() -> Result<Vec<WindowInfo>> {
    tokio::task::spawn_blocking(|| {
        let mut windows = enumerate_windows()?;
        windows.truncate(100);
        Ok(windows.into_iter().map(|(_, info)| info).collect())
    })
    .await
    .map_err(|err| anyhow!("window list task: {err}"))?
}

pub fn window_matches(query: &str, window: &WindowInfo) -> bool {
    let query = normalize_for_match(query);
    if query.is_empty() {
        return false;
    }
    normalize_for_match(&window.title).contains(&query)
        || normalize_for_match(&window.process).contains(&query)
}

pub async fn window_action(action: &str, query: &str) -> Result<WindowActionOutcome> {
    let action = action.to_string();
    let query = query.to_string();
    tokio::task::spawn_blocking(move || {
        let query = query.trim();
        if query.is_empty() {
            bail!("нужен query: часть заголовка или имени процесса");
        }
        let windows = enumerate_windows()?;
        let mut matches: Vec<(HWND, WindowInfo)> = windows
            .into_iter()
            .filter(|(_, info)| window_matches(query, info))
            .collect();
        if matches.is_empty() {
            return Ok(WindowActionOutcome::NotFound);
        }

        let exact_query = normalize_for_match(query);
        let exact: Vec<&(HWND, WindowInfo)> = matches
            .iter()
            .filter(|(_, info)| normalize_for_match(&info.title) == exact_query)
            .collect();
        if exact.len() == 1 {
            let (hwnd, info) = exact[0];
            return apply_window_action(&action, *hwnd, info.clone());
        }
        if matches.len() > 1 {
            matches.truncate(10);
            return Ok(WindowActionOutcome::Ambiguous(
                matches.into_iter().map(|(_, info)| info).collect(),
            ));
        }
        let (hwnd, info) = matches.remove(0);
        apply_window_action(&action, hwnd, info)
    })
    .await
    .map_err(|err| anyhow!("window action task: {err}"))?
}

fn apply_window_action(action: &str, hwnd: HWND, info: WindowInfo) -> Result<WindowActionOutcome> {
    match action {
        "focus" => {
            unsafe {
                let _ = ShowWindow(hwnd, SW_RESTORE);
                let _ = SetForegroundWindow(hwnd);
            }
            Ok(WindowActionOutcome::Done(info))
        }
        "minimize" => {
            unsafe {
                let _ = ShowWindow(hwnd, SW_MINIMIZE);
            }
            Ok(WindowActionOutcome::Done(info))
        }
        "maximize" => {
            unsafe {
                let _ = ShowWindow(hwnd, SW_MAXIMIZE);
            }
            Ok(WindowActionOutcome::Done(info))
        }
        "restore" => {
            unsafe {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            Ok(WindowActionOutcome::Done(info))
        }
        "close" => {
            unsafe {
                PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0))?;
            }
            Ok(WindowActionOutcome::Done(info))
        }
        other => bail!("неизвестное действие окна: {other}"),
    }
}

// ---- clipboard --------------------------------------------------------

pub async fn read_clipboard() -> Result<String> {
    tokio::task::spawn_blocking(|| {
        let mut clipboard =
            arboard::Clipboard::new().map_err(|err| anyhow!("буфер обмена: {err}"))?;
        match clipboard.get_text() {
            Ok(text) if !text.trim().is_empty() => Ok(text),
            Ok(_) => bail!("буфер обмена пуст"),
            Err(err) => bail!("в буфере обмена нет текста: {err}"),
        }
    })
    .await
    .map_err(|err| anyhow!("clipboard task: {err}"))?
}

pub async fn write_clipboard(text: &str) -> Result<()> {
    let text = text.to_string();
    tokio::task::spawn_blocking(move || {
        let mut clipboard =
            arboard::Clipboard::new().map_err(|err| anyhow!("буфер обмена: {err}"))?;
        clipboard
            .set_text(text)
            .map_err(|err| anyhow!("не удалось записать в буфер обмена: {err}"))
    })
    .await
    .map_err(|err| anyhow!("clipboard task: {err}"))?
}

// ---- system info ------------------------------------------------------

fn system_info_blocking() -> Result<SystemSnapshot> {
    let mut system = System::new_all().map_err(|err| anyhow!("sysinfo: {err}"))?;
    // CPU and per-process usage are deltas between refreshes; sleep between them
    // so the numbers cover a real interval instead of two back-to-back samples.
    std::thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL.max(Duration::from_millis(200)));
    system.refresh_cpu_usage();
    system.refresh_processes(sysinfo::ProcessesToUpdate::All, true);

    let mut processes: Vec<ProcessInfo> = system
        .processes()
        .values()
        .map(|process| ProcessInfo {
            name: process.name().to_string_lossy().to_string(),
            memory_bytes: process.memory(),
            cpu_percent: process.cpu_usage(),
        })
        .collect();

    let mut top_memory = processes.clone();
    top_memory.sort_by_key(|process| std::cmp::Reverse(process.memory_bytes));
    top_memory.truncate(5);

    processes.sort_by(|a, b| b.cpu_percent.total_cmp(&a.cpu_percent));
    processes.truncate(5);

    let disks = Disks::new_with_refreshed_list()
        .map(|disks| {
            disks
                .iter()
                .map(|disk| DiskInfo {
                    mount_point: disk.mount_point().display().to_string(),
                    total_bytes: disk.total_space(),
                    free_bytes: disk.available_space(),
                })
                .collect()
        })
        .unwrap_or_default();

    Ok(SystemSnapshot {
        cpu_percent: system.global_cpu_usage(),
        cores: system.cpus().len(),
        ram_used_bytes: system.used_memory(),
        ram_total_bytes: system.total_memory(),
        disks,
        top_memory,
        top_cpu: processes,
    })
}

pub async fn system_info() -> Result<SystemSnapshot> {
    tokio::task::spawn_blocking(system_info_blocking)
        .await
        .map_err(|err| anyhow!("system info task: {err}"))?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(name: &str, target: &str, source: AppSource) -> AppEntry {
        AppEntry {
            name: name.to_string(),
            target: target.to_string(),
            source,
        }
    }

    #[test]
    fn normalizes_aliases_and_fuzzy_matches() {
        assert_eq!(normalize_app_name("Google Chrome.exe"), "google chrome");
        assert_eq!(normalize_app_name("Notepad++"), "notepad");
        assert_eq!(
            normalize_for_match("  Visual   Studio Code "),
            "visual studio code"
        );

        assert!(app_score("chrome", "google chrome").is_some());
        assert!(app_score("notpad", "notepad").is_some());
        assert!(app_score("code", "visual studio code").is_some());
        assert!(app_score("xyzzy", "notepad").is_none());
    }

    #[test]
    fn configured_aliases_win_over_discovered_entries() {
        let merged = dedup_entries(vec![
            app(
                "Google Chrome",
                "https://example.com",
                AppSource::Configured,
            ),
            app(
                "Google Chrome",
                "C:\\Chrome\\chrome.exe",
                AppSource::Registry,
            ),
            app("Notepad", "C:\\Notepad\\notepad.exe", AppSource::StartMenu),
        ]);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].source, AppSource::Configured);

        let ranked = rank_apps("chrome", &merged);
        assert_eq!(ranked[0].source, AppSource::Configured);
    }

    #[test]
    fn window_filter_matches_title_or_process() {
        let window = WindowInfo {
            title: "Visual Studio Code".to_string(),
            process: "Code.exe".to_string(),
        };
        assert!(window_matches("visual", &window));
        assert!(window_matches("code.exe", &window));
        assert!(!window_matches("spotify", &window));
        assert!(!window_matches("  ", &window));
    }
}
