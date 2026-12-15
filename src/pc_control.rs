//! Windows PC control: installed-app discovery, windows, clipboard and system info.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use sysinfo::{Disks, System};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, HWND, LPARAM, RECT, WPARAM,
};
use windows::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ,
    RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW,
};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentThreadId, OpenProcess, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumWindows, GWL_EXSTYLE, GetClassNameW, GetForegroundWindow, GetWindowLongW,
    GetWindowRect, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic,
    IsWindowVisible, MONITORINFOF_PRIMARY, PostMessageW, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE,
    SW_SHOW, SW_SHOWNORMAL, SWP_NOACTIVATE, SWP_NOZORDER, SetForegroundWindow, SetWindowPos,
    ShowWindow, WM_CLOSE, WS_EX_TOOLWINDOW,
};
use windows::core::{BOOL, PCWSTR, PWSTR};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppSource {
    Configured,
    PcMap,
    Registry,
    StartMenu,
}

impl AppSource {
    pub fn label(self) -> &'static str {
        match self {
            AppSource::Configured => "apps.json",
            AppSource::PcMap => "pc_map.json",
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
    /// 1-based monitor index from `list_monitors`, or 0 when unknown.
    pub monitor: u32,
    /// Last measured window rectangle (left, top, right, bottom), if known.
    pub bounds: Option<(i32, i32, i32, i32)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorInfo {
    pub index: u32,
    pub primary: bool,
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub work_left: i32,
    pub work_top: i32,
    pub work_right: i32,
    pub work_bottom: i32,
}

impl MonitorInfo {
    pub fn width(&self) -> i32 {
        self.right - self.left
    }

    pub fn height(&self) -> i32 {
        self.bottom - self.top
    }

    pub fn work_width(&self) -> i32 {
        self.work_right - self.work_left
    }

    pub fn work_height(&self) -> i32 {
        self.work_bottom - self.work_top
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
pub struct PcMacro {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub command: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
pub struct PcMap {
    #[serde(default)]
    pub folders: HashMap<String, String>,
    #[serde(default)]
    pub apps: HashMap<String, String>,
    #[serde(default)]
    pub playlists: Vec<String>,
    #[serde(default)]
    pub macros: Vec<PcMacro>,
    #[serde(default)]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
pub struct PcFolderSummary {
    pub name: String,
    pub path: String,
}

/// Serializable, UI-facing view of the indexed PC map.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
pub struct PcSummary {
    pub apps: Vec<String>,
    pub folders: Vec<PcFolderSummary>,
    pub playlists: Vec<String>,
    pub macros: Vec<String>,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone)]
pub enum WindowActionOutcome {
    Done(WindowInfo),
    DoneMany(Vec<WindowInfo>),
    Ambiguous(Vec<WindowInfo>),
    NotFound,
}

static PC_MAP: OnceLock<RwLock<&'static PcMap>> = OnceLock::new();
static PC_PASSPORT: OnceLock<RwLock<&'static str>> = OnceLock::new();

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

/// Optional personal PC map. Missing or invalid files fall back to an empty map.
pub fn pc_map() -> &'static PcMap {
    let lock = PC_MAP.get_or_init(|| RwLock::new(Box::leak(Box::new(load_pc_map()))));
    lock.read()
        .map(|map| *map)
        .unwrap_or_else(|poisoned| *poisoned.into_inner())
}

/// Human-facing summary used by the desktop Computer view.
pub fn summary() -> PcSummary {
    summary_from_map(pc_map())
}

fn summary_from_map(map: &PcMap) -> PcSummary {
    let mut apps: Vec<String> = map.apps.keys().cloned().collect();
    apps.sort_by_key(|name| name.to_lowercase());
    apps.dedup();

    let mut folders: Vec<PcFolderSummary> = map
        .folders
        .iter()
        .map(|(name, path)| PcFolderSummary {
            name: name.clone(),
            path: path.clone(),
        })
        .collect();
    folders.sort_by_key(|folder| folder.name.to_lowercase());

    let mut playlists = map.playlists.clone();
    playlists.sort_by_key(|name| name.to_lowercase());
    playlists.dedup();

    let mut macros: Vec<String> = map.macros.iter().map(|mac| mac.name.clone()).collect();
    macros.sort_by_key(|name| name.to_lowercase());
    macros.dedup();

    PcSummary {
        apps,
        folders,
        playlists,
        macros,
        notes: map.notes.clone(),
    }
}

fn load_pc_map() -> PcMap {
    let path = crate::config::resolve_runtime_path("pc_map.json");
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return PcMap::default();
    };
    match parse_pc_map(&raw) {
        Ok(map) => map,
        Err(err) => {
            eprintln!("pc_map.json: {err}; personal PC map disabled");
            PcMap::default()
        }
    }
}

fn publish_pc_map(map: PcMap) {
    let lock = PC_MAP.get_or_init(|| RwLock::new(Box::leak(Box::new(PcMap::default()))));
    // Rescans are rare; leaking the previous map keeps `pc_map()` call sites
    // borrowing a stable static reference without locking on every read.
    if let Ok(mut slot) = lock.write() {
        *slot = Box::leak(Box::new(map));
    }
}

fn sanitize_path_entry(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') || trimmed.chars().any(char::is_control) {
        return None;
    }
    let trimmed = trimmed.trim_matches('"').trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return None;
    }
    Some(trimmed.to_string())
}

fn parse_pc_map(raw: &str) -> Result<PcMap, serde_json::Error> {
    let mut map: PcMap = serde_json::from_str(raw.trim_start_matches('\u{feff}'))?;
    // Generated pc_map.json can contain NUL bytes or accidentally nested
    // quotes in paths. Drop impossible entries instead of letting them shadow
    // a healthy discovered application, and unquote valid targets.
    map.apps = map
        .apps
        .into_iter()
        .filter_map(|(name, target)| sanitize_path_entry(&target).map(|target| (name, target)))
        .collect();
    map.folders = map
        .folders
        .into_iter()
        .filter_map(|(name, path)| sanitize_path_entry(&path).map(|path| (name, path)))
        .collect();
    Ok(map)
}

fn playlist_hints_from_text(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        let lower = line.to_lowercase();
        let Some(position) = lower.find("плейлист").or_else(|| lower.find("playlist"))
        else {
            continue;
        };
        let rest = line[position..]
            .split_once(':')
            .or_else(|| line[position..].split_once('—'))
            .or_else(|| line[position..].split_once('='))
            .map(|(_, value)| value)
            .unwrap_or("");
        for item in rest.split([',', ';']) {
            let name = item.trim().trim_matches(|ch: char| {
                ch.is_whitespace() || matches!(ch, '"' | '\'' | '«' | '»' | '“' | '”')
            });
            if (2..=80).contains(&name.chars().count()) {
                out.push(name.to_string());
            }
        }
    }
    out
}

fn standard_folders() -> Vec<(String, PathBuf)> {
    let home = std::env::var("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("C:\\Users\\user"));
    standard_folders_from(&home)
}

fn standard_folders_from(home: &Path) -> Vec<(String, PathBuf)> {
    [
        ("Desktop", "Desktop"),
        ("Downloads", "Downloads"),
        ("Documents", "Documents"),
    ]
    .into_iter()
    .filter_map(|(label, folder)| {
        let direct = home.join(folder);
        if direct.is_dir() {
            return Some((label.to_string(), direct));
        }
        let onedrive = home.join("OneDrive").join(folder);
        onedrive.is_dir().then(|| (label.to_string(), onedrive))
    })
    .collect()
}

fn top_level_folders() -> Vec<(String, PathBuf)> {
    let home = std::env::var("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("C:\\Users\\user"));
    let skip = [
        "AppData",
        "Desktop",
        "Downloads",
        "Documents",
        "Music",
        "Pictures",
        "Videos",
        "OneDrive",
        "Application Data",
        "Cookies",
        "Local Settings",
        "My Documents",
        "NetHood",
        "PrintHood",
        "Recent",
        "SendTo",
        "Start Menu",
        "Templates",
    ];
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(&home) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if name.starts_with('.') || skip.iter().any(|item| item.eq_ignore_ascii_case(name)) {
            continue;
        }
        out.push((name.to_lowercase(), path));
        if out.len() >= 20 {
            break;
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn detected_pc_map() -> PcMap {
    let mut folders = HashMap::new();
    for (name, path) in standard_folders().into_iter().chain(top_level_folders()) {
        folders.insert(name, path.to_string_lossy().to_string());
    }

    let mut apps = HashMap::new();
    for app in discover_apps(Vec::new()).into_iter().take(80) {
        if !app.name.trim().is_empty() && !app.target.trim().is_empty() {
            apps.insert(app.name, app.target);
        }
    }

    let mut playlists = Vec::new();
    for playlist in &crate::aliases::load().local_playlists {
        if !playlist.playlist.trim().is_empty() {
            playlists.push(playlist.playlist.clone());
        }
    }
    if let Ok(context) =
        std::fs::read_to_string(crate::config::resolve_runtime_path("user_context.txt"))
    {
        playlists.extend(playlist_hints_from_text(&context));
    }
    playlists.sort();
    playlists.dedup();

    let mut notes = Vec::new();
    if let Ok(monitors) = monitors_blocking() {
        for monitor in monitors {
            notes.push(format!(
                "Monitor #{}: {}x{} work={}x{} primary={}",
                monitor.index,
                monitor.width(),
                monitor.height(),
                monitor.work_width(),
                monitor.work_height(),
                monitor.primary
            ));
        }
    }

    PcMap {
        folders,
        apps,
        playlists,
        macros: Vec::new(),
        notes,
    }
}

fn merge_maps(mut existing: PcMap, detected: PcMap) -> PcMap {
    for (name, path) in detected.folders {
        existing.folders.entry(name).or_insert(path);
    }
    for (name, target) in detected.apps {
        existing.apps.entry(name).or_insert(target);
    }
    for playlist in detected.playlists {
        if !existing
            .playlists
            .iter()
            .any(|item| item.eq_ignore_ascii_case(&playlist))
        {
            existing.playlists.push(playlist);
        }
    }
    // Generated monitor notes are refreshed; user notes are preserved.
    existing.notes.retain(|note| !note.starts_with("Monitor #"));
    for note in detected.notes {
        if !existing.notes.contains(&note) {
            existing.notes.push(note);
        }
    }
    existing
}

fn write_pc_map_at(path: &Path, force: bool, detected: PcMap) -> Result<PcMap> {
    if path.exists() && !force {
        let raw = std::fs::read_to_string(path).unwrap_or_default();
        return Ok(parse_pc_map(&raw).unwrap_or_default());
    }
    let map = if path.exists() {
        let raw = std::fs::read_to_string(path).unwrap_or_default();
        match parse_pc_map(&raw) {
            Ok(existing) => merge_maps(existing, detected),
            Err(err) => {
                eprintln!("pc_map.json: {err}; regenerating");
                detected
            }
        }
    } else {
        detected
    };
    let json = serde_json::to_string_pretty(&map)?;
    std::fs::write(path, json)
        .with_context(|| format!("не удалось сохранить {}", path.display()))?;
    Ok(map)
}

fn generate_pc_map(force: bool) -> Result<PathBuf> {
    let path = crate::config::resolve_runtime_path("pc_map.json");
    if path.exists() && !force {
        return Ok(path);
    }
    let map = write_pc_map_at(&path, force, detected_pc_map())?;
    publish_pc_map(map);
    refresh_environment_passport();
    Ok(path)
}

/// Create `pc_map.json` on first startup when it does not exist yet.
pub fn auto_generate_pc_map() -> Result<PathBuf> {
    generate_pc_map(false)
}

/// Regenerate/merge `pc_map.json` with fresh folders, apps, monitors and
/// playlists. Existing user macros/notes are preserved.
pub fn rescan_pc_map() -> Result<PathBuf> {
    generate_pc_map(true)
}

/// Russian-to-Latin transliteration used for STT names. It is intentionally
/// phonetic rather than ISO: `ё` -> `e`, `й` -> `y`, `х` -> `kh`.
pub fn transliterate_ru(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.to_lowercase().replace('ё', "е").chars().collect();
    let mut index = 0;
    while index < chars.len() {
        let ch = chars[index];
        if ch == 'д' && chars.get(index + 1) == Some(&'ж') {
            out.push('j');
            index += 2;
            continue;
        }
        let mapped = match ch {
            'а' => "a",
            'б' => "b",
            'в' => "v",
            'г' => "g",
            'д' => "d",
            'е' => "e",
            'ж' => "zh",
            'з' => "z",
            'и' => "i",
            'й' => "y",
            'к' => "k",
            'л' => "l",
            'м' => "m",
            'н' => "n",
            'о' => "o",
            'п' => "p",
            'р' => "r",
            'с' => "s",
            'т' => "t",
            'у' => "u",
            'ф' => "f",
            'х' => "kh",
            'ц' => "ts",
            'ч' => "ch",
            'ш' => "sh",
            'щ' => "shch",
            'ъ' | 'ь' => "",
            'ы' => "y",
            'э' => "e",
            'ю' => "yu",
            'я' => "ya",
            other => {
                out.push(other);
                index += 1;
                continue;
            }
        };
        out.push_str(mapped);
        index += 1;
    }
    out
}

/// Consonant skeleton used for loose phonetic matching("Роуд Трип" ~ "Road Trip").
pub fn phonetic_key(input: &str) -> String {
    let latin = transliterate_ru(&normalize_for_match(input));
    latin
        .chars()
        .filter_map(|ch| match ch {
            'a' | 'e' | 'i' | 'o' | 'u' | 'y' | 'h' | ' ' => None,
            'c' | 'q' => Some('k'),
            'w' => Some('v'),
            'x' => {
                // Keep one consonant; exact `ks` is rarely useful here.
                Some('k')
            }
            other if other.is_ascii_alphabetic() => Some(other),
            _ => None,
        })
        .collect()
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

/// Loose name score for apps/playlists: exact, transliterated, consonant
/// skeleton, then edit distance.
pub fn fuzzy_name_score(query: &str, candidate: &str) -> Option<u32> {
    let query = normalize_for_match(query);
    let candidate = normalize_for_match(candidate);
    if query.is_empty() || candidate.is_empty() {
        return None;
    }
    if query == candidate {
        return Some(0);
    }
    let query_latin = transliterate_ru(&query);
    let candidate_latin = transliterate_ru(&candidate);
    if query_latin == candidate_latin {
        return Some(5);
    }
    let query_key = phonetic_key(&query);
    let candidate_key = phonetic_key(&candidate);
    if !query_key.is_empty() && query_key == candidate_key {
        return Some(12);
    }
    let query_key_len = query_key.chars().count();
    let candidate_key_len = candidate_key.chars().count();
    if query_key_len >= 3
        && candidate_key_len >= 3
        && (candidate_key.contains(&query_key) || query_key.contains(&candidate_key))
        && query_key_len.min(candidate_key_len) * 5 >= query_key_len.max(candidate_key_len) * 3
    {
        return Some(35);
    }
    if (!candidate_latin.is_empty() && query_latin.starts_with(&candidate_latin))
        || (!query_latin.is_empty() && query_latin.contains(&candidate_latin))
    {
        return Some(50);
    }
    if query_latin.chars().count() >= 3 {
        let distance = levenshtein(&query_latin, &candidate_latin);
        if distance <= 2 {
            return Some(100 + distance as u32);
        }
    }
    if query_key.chars().count() >= 3 && levenshtein(&query_key, &candidate_key) <= 1 {
        return Some(120);
    }
    None
}

const APP_ALIASES: &[(&str, &str)] = &[
    ("блокнот", "notepad"),
    ("проводник", "explorer"),
    ("калькулятор", "calculator"),
    ("диспетчер задач", "taskmgr"),
    ("телеграм", "telegram"),
    ("телеграмма", "telegram"),
    ("телега", "telegram"),
    ("брейв", "brave"),
    ("brave", "brave browser"),
    ("хром", "chrome"),
    ("хром браузер", "chrome"),
    ("спотифай", "spotify"),
    ("спотифаем", "spotify"),
    ("терминал", "windows terminal"),
    ("wt", "windows terminal"),
    ("powershell", "windows powershell"),
];

fn app_query_variants(query: &str) -> Vec<String> {
    let normalized = normalize_for_match(query);
    let mut variants = vec![normalized.clone()];
    if let Some((_, mapped)) = APP_ALIASES
        .iter()
        .find(|(alias, _)| normalize_for_match(alias) == normalized)
    {
        variants.push(normalize_for_match(mapped));
    }
    let translit = transliterate_ru(&normalized);
    if translit != normalized {
        variants.push(translit);
    }
    variants.sort();
    variants.dedup();
    variants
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

fn rank_apps_scored(query: &str, apps: &[AppEntry]) -> Vec<(u32, AppEntry)> {
    let variants = app_query_variants(query);
    let mut scored: Vec<(u32, usize, AppEntry)> = apps
        .iter()
        .filter_map(|app| {
            let name = normalize_app_name(&app.name);
            let score = variants
                .iter()
                .filter_map(|variant| {
                    app_score(variant, &name).or_else(|| fuzzy_name_score(variant, &name))
                })
                .min()?;
            Some((score, app.name.chars().count(), app.clone()))
        })
        .collect();
    scored.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then(a.1.cmp(&b.1))
            .then(a.2.name.cmp(&b.2.name))
    });
    scored
        .into_iter()
        .map(|(score, _, app)| (score, app))
        .collect()
}

#[cfg(test)]
fn rank_apps(query: &str, apps: &[AppEntry]) -> Vec<AppEntry> {
    rank_apps_scored(query, apps)
        .into_iter()
        .map(|(_, app)| app)
        .collect()
}

fn dedup_entries(entries: Vec<AppEntry>) -> Vec<AppEntry> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for mut entry in entries {
        let key = normalize_app_name(&entry.name);
        let Some(target) = sanitize_path_entry(&entry.target) else {
            continue;
        };
        if key.is_empty() || !seen.insert(key) {
            continue;
        }
        entry.target = target;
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

const APP_DISCOVERY_TTL: Duration = Duration::from_secs(120);
type AppDiscoveryCache = (Instant, Vec<AppEntry>);

fn installed_apps_cached() -> Vec<AppEntry> {
    static CACHE: OnceLock<Mutex<Option<AppDiscoveryCache>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cache.lock()
        && let Some((at, entries)) = guard.as_ref()
        && at.elapsed() < APP_DISCOVERY_TTL
    {
        return entries.clone();
    }

    let mut entries = registry_entries(
        HKEY_LOCAL_MACHINE,
        "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\App Paths",
    );
    entries.extend(registry_entries(
        HKEY_CURRENT_USER,
        "Software\\Microsoft\\Windows\\CurrentVersion\\App Paths",
    ));
    entries.extend(start_menu_entries());
    let entries = dedup_entries(entries);
    if let Ok(mut guard) = cache.lock() {
        *guard = Some((Instant::now(), entries.clone()));
    }
    entries
}

fn discover_all(configured: Vec<AppEntry>) -> Vec<AppEntry> {
    let mut entries = configured;
    entries.extend(installed_apps_cached());
    dedup_entries(entries)
}

/// Discover configured, registry and Start Menu apps using the shared 120 s
/// cache for the expensive filesystem/registry walk.
pub fn discover_apps(configured: Vec<AppEntry>) -> Vec<AppEntry> {
    discover_all(configured)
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

    let ranked = rank_apps_scored(&query, &apps);
    if ranked.is_empty() {
        return Ok(no_match_message(&query, &apps));
    }
    let exact = normalize_for_match(&query);
    let variants = app_query_variants(&query);
    let exact_matches: Vec<&AppEntry> = ranked
        .iter()
        .filter(|(_, app)| {
            let name = normalize_app_name(&app.name);
            name == exact || variants.contains(&name)
        })
        .map(|(_, app)| app)
        .collect();
    const AUTO_LAUNCH_MAX_SCORE: u32 = 60;
    let chosen = if exact_matches.len() == 1 {
        Some(exact_matches[0].clone())
    } else if ranked.len() == 1 && ranked[0].0 <= AUTO_LAUNCH_MAX_SCORE {
        Some(ranked[0].1.clone())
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

    let mut names: Vec<String> = ranked
        .iter()
        .take(8)
        .map(|(_, app)| app.name.clone())
        .collect();
    names.dedup();
    Ok(format!(
        "Уточни, какое приложение открыть: {}",
        names.join(", ")
    ))
}

fn shell_execute_error(code: isize) -> String {
    match code {
        0 => "недостаточно памяти".to_string(),
        2 => "файл не найден".to_string(),
        3 => "путь не найден".to_string(),
        5 => "доступ запрещён".to_string(),
        26 => "ошибка общего доступа".to_string(),
        27 => "неполная ассоциация файла".to_string(),
        28..=31 => "ошибка DDE".to_string(),
        32 => "библиотека DLL не найдена".to_string(),
        other => format!("код ShellExecute={other}"),
    }
}

#[cfg(windows)]
fn shell_execute_open(target: &str, params: Option<&str>) -> Result<()> {
    let wide: Vec<u16> = target.encode_utf16().chain(Some(0)).collect();
    let operation: Vec<u16> = "open\0".encode_utf16().collect();
    let params_wide: Option<Vec<u16>> = params
        .filter(|value| !value.trim().is_empty())
        .map(|value| value.encode_utf16().chain(Some(0)).collect());
    let result = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(operation.as_ptr()),
            PCWSTR(wide.as_ptr()),
            params_wide
                .as_deref()
                .map_or(PCWSTR::null(), |params| PCWSTR(params.as_ptr())),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    let code = result.0 as isize;
    if code <= 32 {
        bail!("{}", shell_execute_error(code));
    }
    Ok(())
}

#[cfg(not(windows))]
fn shell_execute_open(target: &str, _params: Option<&str>) -> Result<()> {
    std::process::Command::new(target)
        .spawn()
        .with_context(|| format!("не удалось запустить {target}"))?;
    Ok(())
}

async fn launch(app: &AppEntry) -> Result<()> {
    launch_with_params(app, None).await
}

async fn launch_with_params(app: &AppEntry, params: Option<&str>) -> Result<()> {
    let target = sanitize_path_entry(&app.target)
        .ok_or_else(|| anyhow!("некорректная цель запуска для «{}»", app.name))?;
    let name = app.name.clone();
    let params = params.map(str::to_string);
    tokio::task::spawn_blocking(move || shell_execute_open(&target, params.as_deref()))
        .await
        .map_err(|err| anyhow!("launch task: {err}"))?
        .with_context(|| format!("не удалось открыть «{name}»"))
}

pub async fn open_external_url(url: &str) -> Result<()> {
    let url = url.trim();
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        bail!("URL must start with http:// or https://");
    }
    let target = url.to_string();
    tokio::task::spawn_blocking(move || shell_execute_open(&target, None))
        .await
        .map_err(|err| anyhow!("open URL task: {err}"))??;
    Ok(())
}

pub async fn open_external_url_in_browser(
    browser: &str,
    url: &str,
    configured: Vec<AppEntry>,
) -> Result<String> {
    let url = url.trim();
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        bail!("URL must start with http:// or https://");
    }
    let browser = browser.trim();
    if browser.is_empty() {
        open_external_url(url).await?;
        return Ok(format!("Открыл {url}"));
    }
    let query = browser.to_string();
    let apps = tokio::task::spawn_blocking(move || discover_all(configured))
        .await
        .map_err(|err| anyhow!("app discovery task: {err}"))?;
    let ranked: Vec<(u32, AppEntry)> = rank_apps_scored(&query, &apps)
        .into_iter()
        .filter(|(_, app)| {
            let target = app.target.trim().to_lowercase();
            !(target.starts_with("http://") || target.starts_with("https://"))
        })
        .collect();
    const AUTO_LAUNCH_MAX_SCORE: u32 = 60;
    let Some((score, app)) = ranked.first().cloned() else {
        bail!("Не нашёл браузер «{browser}» в системе");
    };
    if score > AUTO_LAUNCH_MAX_SCORE {
        let names: Vec<String> = ranked
            .iter()
            .take(5)
            .map(|(_, app)| app.name.clone())
            .collect();
        bail!(
            "Не нашёл браузер «{browser}». Возможные варианты: {}",
            names.join(", ")
        );
    }
    launch_with_params(&app, Some(url)).await?;
    Ok(format!(
        "Открыл {url} в {} (источник: {}).",
        app.name,
        app.source.label()
    ))
}

// ---- windows ----------------------------------------------------------

fn window_class(hwnd: HWND) -> String {
    let mut buffer = [0u16; 256];
    let len = unsafe { GetClassNameW(hwnd, &mut buffer) }.max(0) as usize;
    String::from_utf16_lossy(&buffer[..len.min(buffer.len())])
}

fn is_shell_window(hwnd: HWND) -> bool {
    matches!(
        window_class(hwnd).as_str(),
        "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
    )
}

fn window_rect(hwnd: HWND) -> Option<RECT> {
    let mut rect = RECT::default();
    unsafe { GetWindowRect(hwnd, &mut rect) }.ok()?;
    Some(rect)
}

fn monitor_index_for_rect(monitors: &[MonitorInfo], rect: &RECT) -> u32 {
    if monitors.is_empty() {
        return 0;
    }
    let center_x = (rect.left + rect.right) / 2;
    let center_y = (rect.top + rect.bottom) / 2;
    if let Some(monitor) = monitors.iter().find(|monitor| {
        center_x >= monitor.left
            && center_x < monitor.right
            && center_y >= monitor.top
            && center_y < monitor.bottom
    }) {
        return monitor.index;
    }
    monitors
        .iter()
        .max_by_key(|monitor| {
            let left = rect.left.max(monitor.left);
            let top = rect.top.max(monitor.top);
            let right = rect.right.min(monitor.right);
            let bottom = rect.bottom.min(monitor.bottom);
            (right - left).max(0) as i64 * (bottom - top).max(0) as i64
        })
        .map(|monitor| monitor.index)
        .unwrap_or(0)
}

unsafe extern "system" fn enum_monitor(
    monitor: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    let monitors = unsafe { &mut *(lparam.0 as *mut Vec<MonitorInfo>) };
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetMonitorInfoW(monitor, &mut info).as_bool() } {
        monitors.push(MonitorInfo {
            index: monitors.len() as u32 + 1,
            primary: info.dwFlags & MONITORINFOF_PRIMARY != 0,
            left: info.rcMonitor.left,
            top: info.rcMonitor.top,
            right: info.rcMonitor.right,
            bottom: info.rcMonitor.bottom,
            work_left: info.rcWork.left,
            work_top: info.rcWork.top,
            work_right: info.rcWork.right,
            work_bottom: info.rcWork.bottom,
        });
    }
    BOOL(1)
}

fn ensure_dpi_aware() {
    static DPI: OnceLock<()> = OnceLock::new();
    DPI.get_or_init(|| unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    });
}

fn monitors_blocking() -> Result<Vec<MonitorInfo>> {
    ensure_dpi_aware();
    let mut monitors = Vec::new();
    let ok = unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(enum_monitor),
            LPARAM(&mut monitors as *mut _ as isize),
        )
    };
    if !ok.as_bool() {
        bail!("EnumDisplayMonitors failed");
    }
    Ok(monitors)
}

pub async fn list_monitors() -> Result<Vec<MonitorInfo>> {
    tokio::task::spawn_blocking(monitors_blocking)
        .await
        .map_err(|err| anyhow!("monitor list task: {err}"))?
}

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

struct EnumWindowContext {
    windows: Vec<(HWND, WindowInfo)>,
    monitors: Vec<MonitorInfo>,
}

unsafe extern "system" fn enum_window(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let context = unsafe { &mut *(lparam.0 as *mut EnumWindowContext) };
    if context.windows.len() >= 200 {
        return BOOL(0);
    }
    if unsafe { IsWindowVisible(hwnd).as_bool() } {
        let ex_style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
        if ex_style & WS_EX_TOOLWINDOW.0 == 0 {
            let title = window_title(hwnd);
            if !title.trim().is_empty() {
                let monitor = window_rect(hwnd)
                    .map(|rect| monitor_index_for_rect(&context.monitors, &rect))
                    .unwrap_or(0);
                context.windows.push((
                    hwnd,
                    WindowInfo {
                        title,
                        process: window_process(hwnd),
                        monitor,
                        bounds: window_rect(hwnd)
                            .map(|rect| (rect.left, rect.top, rect.right, rect.bottom)),
                    },
                ));
            }
        }
    }
    BOOL(1)
}

fn enumerate_windows() -> Result<Vec<(HWND, WindowInfo)>> {
    ensure_dpi_aware();
    let mut context = EnumWindowContext {
        windows: Vec::new(),
        monitors: monitors_blocking()?,
    };
    unsafe {
        EnumWindows(Some(enum_window), LPARAM(&mut context as *mut _ as isize))?;
    }
    Ok(context.windows)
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
    let monitors = monitors_blocking().unwrap_or_default();
    let monitor = window_rect(hwnd)
        .map(|rect| monitor_index_for_rect(&monitors, &rect))
        .unwrap_or(0);
    let bounds = window_rect(hwnd).map(|rect| (rect.left, rect.top, rect.right, rect.bottom));
    Ok(WindowInfo {
        title: if title.trim().is_empty() {
            "(без заголовка)".to_string()
        } else {
            title
        },
        process,
        monitor,
        bounds,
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
    let variants = app_query_variants(&query);
    let title = normalize_for_match(&window.title);
    let process = normalize_for_match(&window.process);
    if variants.iter().any(|variant| {
        !variant.is_empty() && (title.contains(variant) || process.contains(variant))
    }) {
        return true;
    }
    // Allow app aliases/typos and localized names ("Проводник" -> explorer.exe)
    // to match a window by its process or title tokens.
    if !process.is_empty()
        && variants
            .iter()
            .any(|variant| fuzzy_name_score(variant, &process).is_some_and(|score| score <= 60))
    {
        return true;
    }
    variants.iter().any(|variant| {
        title
            .split_whitespace()
            .any(|word| fuzzy_name_score(variant, word).is_some_and(|score| score <= 45))
    })
}

fn activate_window(hwnd: HWND) {
    ensure_dpi_aware();
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let foreground = GetForegroundWindow();
        let foreground_thread = if foreground.0.is_null() {
            0
        } else {
            GetWindowThreadProcessId(foreground, None)
        };
        let current_thread = GetCurrentThreadId();
        let attached = foreground_thread != 0 && foreground_thread != current_thread && {
            let _ = AttachThreadInput(current_thread, foreground_thread, true);
            true
        };
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
        if attached {
            let _ = AttachThreadInput(current_thread, foreground_thread, false);
        }
    }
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
            let same_process = matches.iter().all(|(_, info)| {
                !info.process.is_empty()
                    && normalize_for_match(&info.process)
                        == normalize_for_match(&matches[0].1.process)
            });
            if same_process && matches!(action.as_str(), "minimize" | "close") {
                let mut done = Vec::with_capacity(matches.len());
                for (hwnd, info) in matches {
                    apply_window_action(&action, hwnd, info.clone())?;
                    done.push(info);
                }
                return Ok(WindowActionOutcome::DoneMany(done));
            }
            if same_process && action == "focus" {
                let (hwnd, info) = matches.remove(0);
                return apply_window_action(&action, hwnd, info);
            }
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

/// Minimize every visible top-level application window, skipping shell and
/// tool windows. Returns the windows that were minimized.
pub async fn minimize_all_windows() -> Result<Vec<WindowInfo>> {
    tokio::task::spawn_blocking(|| {
        let windows = enumerate_windows()?;
        let mut done = Vec::new();
        for (hwnd, info) in windows {
            if is_shell_window(hwnd) || info.process.is_empty() {
                continue;
            }
            unsafe {
                let _ = ShowWindow(hwnd, SW_MINIMIZE);
            }
            done.push(info);
        }
        Ok(done)
    })
    .await
    .map_err(|err| anyhow!("minimize all task: {err}"))?
}

/// Move the best matching window to a 1-based monitor and apply a layout.
pub async fn move_window_to_monitor(
    query: &str,
    monitor: u32,
    layout: &str,
    maximize: bool,
) -> Result<WindowActionOutcome> {
    let query = query.trim().to_string();
    let layout = layout.to_string();
    tokio::task::spawn_blocking(move || {
        if query.is_empty() {
            bail!("нужен query: часть заголовка или имени процесса");
        }
        if monitor == 0 {
            bail!("monitor должен быть 1..N");
        }
        let monitors = monitors_blocking()?;
        let Some(target) = monitors.iter().find(|item| item.index == monitor) else {
            bail!("монитор {monitor} не найден (всего {})", monitors.len());
        };
        let windows = enumerate_windows()?;
        let matches: Vec<(HWND, WindowInfo)> = windows
            .into_iter()
            .filter(|(_, info)| window_matches(&query, info))
            .collect();
        let (hwnd, info) = match pick_window(&query, matches) {
            Ok(found) => found,
            Err(outcome) => return Ok(outcome),
        };
        tile_window_on_monitor(hwnd, info, target, &layout, maximize)
    })
    .await
    .map_err(|err| anyhow!("move to monitor task: {err}"))?
}

/// Tile the best matching window using a layout. Without a monitor index the
/// window stays on its current monitor.
pub async fn tile_window(
    query: &str,
    layout: &str,
    monitor: Option<u32>,
) -> Result<WindowActionOutcome> {
    let query = query.trim().to_string();
    let layout = layout.to_string();
    tokio::task::spawn_blocking(move || {
        if query.is_empty() {
            bail!("нужен query: часть заголовка или имени процесса");
        }
        let monitors = monitors_blocking()?;
        let windows = enumerate_windows()?;
        let matches: Vec<(HWND, WindowInfo)> = windows
            .into_iter()
            .filter(|(_, info)| window_matches(&query, info))
            .collect();
        let (hwnd, info) = match pick_window(&query, matches) {
            Ok(found) => found,
            Err(outcome) => return Ok(outcome),
        };
        let wanted = monitor.unwrap_or(info.monitor);
        let target = monitors
            .iter()
            .find(|item| item.index == wanted)
            .or_else(|| monitors.iter().find(|item| item.primary))
            .or_else(|| monitors.first())
            .context("мониторы не найдены")?;
        tile_window_on_monitor(hwnd, info, target, &layout, false)
    })
    .await
    .map_err(|err| anyhow!("tile window task: {err}"))?
}

fn pick_window(
    query: &str,
    mut matches: Vec<(HWND, WindowInfo)>,
) -> std::result::Result<(HWND, WindowInfo), WindowActionOutcome> {
    if matches.is_empty() {
        return Err(WindowActionOutcome::NotFound);
    }
    let exact_query = normalize_for_match(query);
    if let Some(index) = matches
        .iter()
        .position(|(_, info)| normalize_for_match(&info.title) == exact_query)
    {
        return Ok(matches.remove(index));
    }
    if matches.len() > 1 {
        let same_process = matches.iter().all(|(_, info)| {
            !info.process.is_empty()
                && normalize_for_match(&info.process) == normalize_for_match(&matches[0].1.process)
        });
        if !same_process {
            matches.truncate(10);
            return Err(WindowActionOutcome::Ambiguous(
                matches.into_iter().map(|(_, info)| info).collect(),
            ));
        }
    }
    Ok(matches.remove(0))
}

fn tiling_rect(work: RECT, layout: &str) -> Result<RECT> {
    let width = work.right - work.left;
    let height = work.bottom - work.top;
    let half_w = width / 2;
    let half_h = height / 2;
    let rect = match layout {
        "full" => RECT {
            left: work.left,
            top: work.top,
            right: work.right,
            bottom: work.bottom,
        },
        "left_half" => RECT {
            left: work.left,
            top: work.top,
            right: work.left + half_w,
            bottom: work.bottom,
        },
        "right_half" => RECT {
            left: work.left + half_w,
            top: work.top,
            right: work.right,
            bottom: work.bottom,
        },
        "top_left" => RECT {
            left: work.left,
            top: work.top,
            right: work.left + half_w,
            bottom: work.top + half_h,
        },
        "top_right" => RECT {
            left: work.left + half_w,
            top: work.top,
            right: work.right,
            bottom: work.top + half_h,
        },
        "bottom_left" => RECT {
            left: work.left,
            top: work.top + half_h,
            right: work.left + half_w,
            bottom: work.bottom,
        },
        "bottom_right" => RECT {
            left: work.left + half_w,
            top: work.top + half_h,
            right: work.right,
            bottom: work.bottom,
        },
        other => bail!("неизвестный layout: {other}"),
    };
    Ok(rect)
}

fn compensate_dwm_borders(window_rect: RECT, visible_rect: RECT, target: RECT) -> RECT {
    let left_border = visible_rect.left - window_rect.left;
    let top_border = visible_rect.top - window_rect.top;
    let right_border = window_rect.right - visible_rect.right;
    let bottom_border = window_rect.bottom - visible_rect.bottom;
    RECT {
        left: target.left - left_border,
        top: target.top - top_border,
        right: target.right + right_border,
        bottom: target.bottom + bottom_border,
    }
}

fn visible_window_rect(hwnd: HWND) -> Option<RECT> {
    let mut rect = RECT::default();
    unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut rect as *mut _ as *mut _,
            std::mem::size_of::<RECT>() as u32,
        )
        .ok()?;
    }
    Some(rect)
}

fn tile_window_on_monitor(
    hwnd: HWND,
    mut info: WindowInfo,
    target: &MonitorInfo,
    layout: &str,
    maximize: bool,
) -> Result<WindowActionOutcome> {
    ensure_dpi_aware();
    let work = RECT {
        left: target.work_left,
        top: target.work_top,
        right: target.work_right,
        bottom: target.work_bottom,
    };
    let target_rect = tiling_rect(work, layout)?;
    unsafe {
        let _ = ShowWindow(hwnd, SW_RESTORE);
    }
    let current = window_rect(hwnd).context("не удалось прочитать окно")?;
    let visible = visible_window_rect(hwnd).unwrap_or(current);
    let adjusted = compensate_dwm_borders(current, visible, target_rect);
    unsafe {
        SetWindowPos(
            hwnd,
            None,
            adjusted.left,
            adjusted.top,
            adjusted.right - adjusted.left,
            adjusted.bottom - adjusted.top,
            SWP_NOZORDER | SWP_NOACTIVATE,
        )?;
        if maximize {
            let _ = ShowWindow(hwnd, SW_MAXIMIZE);
        }
    }
    let actual = window_rect(hwnd).unwrap_or(adjusted);
    activate_window(hwnd);
    let monitors = monitors_blocking().unwrap_or_default();
    info.monitor = monitor_index_for_rect(&monitors, &actual);
    info.bounds = Some((actual.left, actual.top, actual.right, actual.bottom));
    Ok(WindowActionOutcome::Done(info))
}

fn apply_window_action(action: &str, hwnd: HWND, info: WindowInfo) -> Result<WindowActionOutcome> {
    match action {
        "focus" => {
            activate_window(hwnd);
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

fn disks_snapshot() -> Vec<DiskInfo> {
    Disks::new_with_refreshed_list()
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
        .unwrap_or_default()
}

fn system_info_blocking(focus: &str) -> Result<SystemSnapshot> {
    if focus == "disks" {
        // Disk queries must stay fast: no process enumeration and no CPU
        // sampling sleep.
        return Ok(SystemSnapshot {
            cpu_percent: 0.0,
            cores: 0,
            ram_used_bytes: 0,
            ram_total_bytes: 0,
            disks: disks_snapshot(),
            top_memory: Vec::new(),
            top_cpu: Vec::new(),
        });
    }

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

    Ok(SystemSnapshot {
        cpu_percent: system.global_cpu_usage(),
        cores: system.cpus().len(),
        ram_used_bytes: system.used_memory(),
        ram_total_bytes: system.total_memory(),
        disks: disks_snapshot(),
        top_memory,
        top_cpu: processes,
    })
}

pub async fn system_info(focus: &str) -> Result<SystemSnapshot> {
    let focus = focus.to_string();
    tokio::task::spawn_blocking(move || system_info_blocking(&focus))
        .await
        .map_err(|err| anyhow!("system info task: {err}"))?
}

// ---- environment passport ---------------------------------------------

fn gb_short(bytes: u64) -> String {
    format!("{:.1}", bytes as f64 / 1_073_741_824.0)
}

fn username() -> String {
    std::env::var("USERNAME")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| {
            std::env::var("USERPROFILE").ok().and_then(|path| {
                Path::new(&path)
                    .file_name()
                    .map(|name| name.to_string_lossy().to_string())
            })
        })
        .unwrap_or_else(|| "user".to_string())
}

fn format_environment_passport(
    username: &str,
    folders: &[(String, PathBuf)],
    disks: &[DiskInfo],
    monitors: &[MonitorInfo],
    map: &PcMap,
) -> String {
    let mut out = String::from("[ENVIRONMENT PASSPORT]\n");
    out.push_str(&format!("Windows user: {username}\n"));
    out.push_str("Standard folders: ");
    out.push_str(
        &folders
            .iter()
            .map(|(name, path)| format!("{name}={}", path.display()))
            .collect::<Vec<_>>()
            .join("; "),
    );
    out.push('\n');
    out.push_str("Drives: ");
    if disks.is_empty() {
        out.push_str("нет данных");
    } else {
        out.push_str(
            &disks
                .iter()
                .take(8)
                .map(|disk| {
                    format!(
                        "{} free={}GB total={}GB",
                        disk.mount_point,
                        gb_short(disk.free_bytes),
                        gb_short(disk.total_bytes)
                    )
                })
                .collect::<Vec<_>>()
                .join("; "),
        );
    }
    out.push('\n');
    out.push_str("Monitors: ");
    if monitors.is_empty() {
        out.push_str("нет данных");
    } else {
        out.push_str(
            &monitors
                .iter()
                .map(|monitor| {
                    format!(
                        "#{}{} {}x{} work={}x{}",
                        monitor.index,
                        if monitor.primary { "*" } else { "" },
                        monitor.width(),
                        monitor.height(),
                        monitor.work_width(),
                        monitor.work_height()
                    )
                })
                .collect::<Vec<_>>()
                .join("; "),
        );
    }
    out.push('\n');

    if !map.folders.is_empty() {
        out.push_str("PC map folders: ");
        out.push_str(
            &map.folders
                .iter()
                .take(10)
                .map(|(name, path)| format!("{name}={path}"))
                .collect::<Vec<_>>()
                .join("; "),
        );
        out.push('\n');
    }
    if !map.playlists.is_empty() {
        out.push_str("Known playlists: ");
        out.push_str(
            &map.playlists
                .iter()
                .take(16)
                .cloned()
                .collect::<Vec<_>>()
                .join(", "),
        );
        out.push('\n');
    }
    if !map.macros.is_empty() {
        out.push_str("PC macros: ");
        out.push_str(
            &map.macros
                .iter()
                .take(8)
                .map(|mac| {
                    if mac.description.trim().is_empty() {
                        mac.name.clone()
                    } else {
                        format!("{} ({})", mac.name, mac.description)
                    }
                })
                .collect::<Vec<_>>()
                .join("; "),
        );
        out.push('\n');
    }
    if !map.notes.is_empty() {
        out.push_str("PC notes: ");
        out.push_str(
            &map.notes
                .iter()
                .take(6)
                .cloned()
                .collect::<Vec<_>>()
                .join("; "),
        );
        out.push('\n');
    }
    out.trim_end().to_string()
}

fn build_environment_passport() -> String {
    let user = username();
    let home = std::env::var("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("C:\\Users\\user"));
    let folders = [
        ("Desktop", home.join("Desktop")),
        ("Downloads", home.join("Downloads")),
        ("Documents", home.join("Documents")),
    ]
    .into_iter()
    .map(|(name, path)| (name.to_string(), path))
    .collect::<Vec<_>>();
    let disks = disks_snapshot();
    let monitors = monitors_blocking().unwrap_or_default();
    format_environment_passport(&user, &folders, &disks, &monitors, pc_map())
}

/// Compact, process-wide cached PC context for the live system prompt.
pub fn environment_passport() -> &'static str {
    let lock = PC_PASSPORT
        .get_or_init(|| RwLock::new(Box::leak(build_environment_passport().into_boxed_str())));
    lock.read()
        .map(|value| *value)
        .unwrap_or_else(|poisoned| *poisoned.into_inner())
}

fn refresh_environment_passport() {
    let lock = PC_PASSPORT
        .get_or_init(|| RwLock::new(Box::leak(build_environment_passport().into_boxed_str())));
    if let Ok(mut slot) = lock.write() {
        *slot = Box::leak(build_environment_passport().into_boxed_str());
    }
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
            monitor: 1,
            bounds: None,
        };
        assert!(window_matches("visual", &window));
        assert!(window_matches("code.exe", &window));
        assert!(!window_matches("spotify", &window));
        assert!(!window_matches("  ", &window));

        let explorer = WindowInfo {
            title: "Downloads".to_string(),
            process: "explorer.exe".to_string(),
            monitor: 1,
            bounds: None,
        };
        assert!(window_matches("Проводник", &explorer));
        assert!(window_matches("explorer", &explorer));
    }

    #[test]
    fn phonetic_app_aliases_match_russian_stt() {
        let apps = vec![
            app("Notepad", "C:\\Windows\\notepad.exe", AppSource::StartMenu),
            app(
                "Google Chrome",
                "C:\\Chrome\\chrome.exe",
                AppSource::Registry,
            ),
            app(
                "Telegram Desktop",
                "C:\\Telegram\\Telegram.exe",
                AppSource::StartMenu,
            ),
        ];
        assert_eq!(rank_apps("блокнот", &apps)[0].name, "Notepad");
        assert_eq!(rank_apps("хром", &apps)[0].name, "Google Chrome");
        assert_eq!(rank_apps("телега", &apps)[0].name, "Telegram Desktop");
    }

    #[test]
    fn fuzzy_playlist_names_survive_transliteration() {
        assert!(fuzzy_name_score("роуд трип", "Road Trip").is_some());
        assert!(fuzzy_name_score("роад трип", "Road Trip").is_some());
        assert!(fuzzy_name_score("роуд треп", "Road Trip").is_some());
        assert!(fuzzy_name_score("роут трип", "Road Trip").is_some());
        assert!(fuzzy_name_score("случайный набор", "Road Trip").is_none());
        assert!(fuzzy_name_score("абракадабрасуперапп 999", "EA").is_none());
        assert!(fuzzy_name_score("абракадабрасуперапп 999", "Hex").is_none());
    }

    #[test]
    fn calculator_alias_resolves_configured_entry_and_junk_query_is_empty() {
        let apps = vec![
            app("calculator", "calc.exe", AppSource::Configured),
            app("EA", "ea.exe", AppSource::StartMenu),
            app("Hex", "hex.exe", AppSource::StartMenu),
            app("code", "code.exe", AppSource::StartMenu),
            app(
                "Windows PowerShell",
                "C:\\PowerShell.lnk",
                AppSource::StartMenu,
            ),
        ];
        assert_eq!(rank_apps("калькулятор", &apps)[0].name, "calculator");
        assert_eq!(rank_apps("powershell", &apps)[0].name, "Windows PowerShell");
        assert!(rank_apps("АбракадабраСуперапп 999", &apps).is_empty());
        assert_eq!(AppSource::PcMap.label(), "pc_map.json");
    }

    #[test]
    fn pc_map_drops_invalid_targets_and_unquotes_paths() {
        let map = parse_pc_map(
            r#"{"apps":{
                "broken":"C:\\Windows\\\u0000powershell.exe",
                "quoted":"\"C:\\Apps\\MediaPlayer\\mediaplayer.exe\"",
                "empty":"   "
            }}"#,
        )
        .unwrap();
        assert!(!map.apps.contains_key("broken"));
        assert!(!map.apps.contains_key("empty"));
        assert_eq!(
            map.apps.get("quoted").map(String::as_str),
            Some(r"C:\Apps\MediaPlayer\mediaplayer.exe")
        );
    }

    #[test]
    fn pc_map_example_parses() {
        let map = parse_pc_map(include_str!("../pc_map.example.json")).unwrap();
        assert!(!map.folders.is_empty());
        assert!(!map.playlists.is_empty());
        assert!(!map.macros.is_empty());
        assert!(!map.notes.is_empty());
        assert!(
            map.playlists
                .iter()
                .any(|playlist| playlist == "Example Mix")
        );
    }

    #[test]
    fn summary_is_sorted_and_stable() {
        let map = PcMap {
            apps: HashMap::from([
                ("Zed".to_string(), "z.exe".to_string()),
                ("alpha".to_string(), "a.exe".to_string()),
            ]),
            folders: HashMap::from([
                ("Work".to_string(), "D:\\Work".to_string()),
                ("Home".to_string(), "C:\\Home".to_string()),
            ]),
            playlists: vec!["Road Trip".to_string(), "Chill".to_string()],
            macros: vec![
                PcMacro {
                    name: "Night".to_string(),
                    description: String::new(),
                    command: "echo".to_string(),
                },
                PcMacro {
                    name: "Morning".to_string(),
                    description: String::new(),
                    command: "echo".to_string(),
                },
            ],
            notes: vec!["Monitor".to_string()],
        };
        let summary = summary_from_map(&map);
        assert_eq!(summary.apps, ["alpha", "Zed"]);
        assert_eq!(
            summary
                .folders
                .iter()
                .map(|folder| folder.name.as_str())
                .collect::<Vec<_>>(),
            ["Home", "Work"]
        );
        assert_eq!(summary.macros, ["Morning", "Night"]);
        assert_eq!(summary.notes, ["Monitor"]);
    }

    #[test]
    fn standard_folders_only_existing_with_onedrive_fallback() {
        let dir = std::env::temp_dir().join(format!(
            "jarvis-folders-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Desktop")).unwrap();
        std::fs::create_dir_all(dir.join("Documents")).unwrap();
        std::fs::create_dir_all(dir.join("OneDrive/Documents")).unwrap();
        std::fs::create_dir_all(dir.join("OneDrive/Downloads")).unwrap();

        let folders: HashMap<String, PathBuf> = standard_folders_from(&dir).into_iter().collect();
        assert_eq!(folders.get("Desktop"), Some(&dir.join("Desktop")));
        assert_eq!(folders.get("Documents"), Some(&dir.join("Documents")));
        assert_eq!(
            folders.get("Downloads"),
            Some(&dir.join("OneDrive").join("Downloads"))
        );

        std::fs::remove_dir_all(dir.join("Documents")).unwrap();
        let folders: HashMap<String, PathBuf> = standard_folders_from(&dir).into_iter().collect();
        assert_eq!(
            folders.get("Documents"),
            Some(&dir.join("OneDrive").join("Documents"))
        );

        std::fs::remove_dir_all(dir.join("OneDrive").join("Downloads")).unwrap();
        let folders: HashMap<String, PathBuf> = standard_folders_from(&dir).into_iter().collect();
        assert!(!folders.contains_key("Downloads"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn auto_generate_pc_map_preserves_existing_entries() {
        let dir = std::env::temp_dir().join(format!(
            "jarvis-pc-map-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("pc_map.json");
        let existing = PcMap {
            folders: HashMap::from([("мои".to_string(), "D:\\Mine".to_string())]),
            macros: vec![PcMacro {
                name: "Мой макрос".to_string(),
                description: String::new(),
                command: "Write-Host ok".to_string(),
            }],
            ..PcMap::default()
        };
        std::fs::write(&path, serde_json::to_string(&existing).unwrap()).unwrap();
        let detected = PcMap {
            folders: HashMap::from([
                ("Desktop".to_string(), "C:\\Users\\u\\Desktop".to_string()),
                ("мои".to_string(), "D:\\Detected".to_string()),
            ]),
            playlists: vec!["Road Trip".to_string()],
            notes: vec!["Monitor #1".to_string()],
            ..PcMap::default()
        };
        let merged = write_pc_map_at(&path, true, detected).unwrap();
        assert_eq!(merged.folders["мои"], "D:\\Mine");
        assert!(merged.folders.contains_key("Desktop"));
        assert_eq!(merged.macros.len(), 1);
        assert_eq!(merged.playlists, ["Road Trip"]);
        let parsed = parse_pc_map(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(parsed, merged);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn tiling_and_dwm_border_math_are_stable() {
        let work = RECT {
            left: -1920,
            top: 0,
            right: 0,
            bottom: 1080,
        };
        let left = tiling_rect(work, "left_half").unwrap();
        assert_eq!((left.left, left.right), (-1920, -960));
        let top_right = tiling_rect(work, "top_right").unwrap();
        assert_eq!(
            (
                top_right.left,
                top_right.top,
                top_right.right,
                top_right.bottom
            ),
            (-960, 0, 0, 540)
        );
        assert!(tiling_rect(work, "bogus").is_err());

        let window = RECT {
            left: 100,
            top: 100,
            right: 900,
            bottom: 700,
        };
        let visible = RECT {
            left: 108,
            top: 131,
            right: 892,
            bottom: 692,
        };
        let target = RECT {
            left: 0,
            top: 0,
            right: 400,
            bottom: 300,
        };
        let adjusted = compensate_dwm_borders(window, visible, target);
        assert_eq!(
            (adjusted.left, adjusted.top, adjusted.right, adjusted.bottom),
            (-8, -31, 408, 308)
        );
    }

    #[test]
    fn environment_passport_is_compact_and_complete() {
        let map = PcMap {
            folders: HashMap::from([("проекты".to_string(), "D:\\Projects".to_string())]),
            playlists: vec!["Road Trip".to_string()],
            macros: vec![PcMacro {
                name: "Звук".to_string(),
                description: "настройки".to_string(),
                command: "Start-Process ms-settings:sound".to_string(),
            }],
            notes: vec!["микрофон основной".to_string()],
            ..PcMap::default()
        };
        let folders = vec![(
            "Desktop".to_string(),
            PathBuf::from("C:\\Users\\alex\\Desktop"),
        )];
        let disks = vec![DiskInfo {
            mount_point: "C:\\".to_string(),
            total_bytes: 1_000_000_000_000,
            free_bytes: 500_000_000_000,
        }];
        let monitors = vec![MonitorInfo {
            index: 1,
            primary: true,
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
            work_left: 0,
            work_top: 0,
            work_right: 1920,
            work_bottom: 1040,
        }];
        let text = format_environment_passport("alex", &folders, &disks, &monitors, &map);
        assert!(text.contains("Windows user: alex"));
        assert!(text.contains("Desktop=C:\\Users\\alex\\Desktop"));
        assert!(text.contains("C:\\ free="));
        assert!(text.contains("#1* 1920x1080"));
        assert!(text.contains("project") || text.contains("проекты"));
        assert!(text.contains("Road Trip"));
        assert!(text.contains("микрофон основной"));
        assert!(text.len() < 3_000);
    }

    #[test]
    fn monitor_index_uses_center_then_overlap() {
        let monitors = vec![
            MonitorInfo {
                index: 1,
                primary: true,
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
                work_left: 0,
                work_top: 0,
                work_right: 1920,
                work_bottom: 1040,
            },
            MonitorInfo {
                index: 2,
                primary: false,
                left: 1920,
                top: 0,
                right: 4480,
                bottom: 1440,
                work_left: 1920,
                work_top: 0,
                work_right: 4480,
                work_bottom: 1400,
            },
        ];
        let left = RECT {
            left: 100,
            top: 100,
            right: 500,
            bottom: 400,
        };
        let right = RECT {
            left: 2100,
            top: 100,
            right: 2600,
            bottom: 400,
        };
        assert_eq!(monitor_index_for_rect(&monitors, &left), 1);
        assert_eq!(monitor_index_for_rect(&monitors, &right), 2);
    }
}
