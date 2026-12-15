use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use base64::Engine;
use futures_util::StreamExt;
use futures_util::future::join_all;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;

use crate::aliases;
use crate::config::Config;
use crate::llm;
use crate::memory;
use crate::pc_control;
use crate::vision;
use crate::windows_media;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
                          (KHTML, like Gecko) Chrome/131.0 Safari/537.36";

const WIKI_UA: &str = "JarvisVoice/0.1 (local desktop assistant; contact: jarvis@example.com)";

/// `cmd.exe` helper with the console window suppressed on Windows.
fn cmd_helper(args: &[&str]) -> tokio::process::Command {
    let mut command = tokio::process::Command::new("cmd");
    command.args(args);
    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW);
    command
}

/// Spotify CLI resolution lives in `spotify_cli`: `SPOTIFY_CLI_JS` override,
/// then the bundled project script (`spotify_cli/spotify.mjs`), then the
/// legacy `~/.spotify-cli` copy, then `sp.cmd` on PATH.
fn sp_command() -> tokio::process::Command {
    crate::spotify_cli::command()
}

fn shell_start(target: &str) -> tokio::process::Command {
    cmd_helper(&["/C", "start", "", target])
}

fn cache() -> &'static Mutex<HashMap<String, (Instant, String)>> {
    static CACHE: OnceLock<Mutex<HashMap<String, (Instant, String)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// After an auth/plan error we do not call Bright Data again for 15 minutes.
static BRIGHTDATA_DEAD_UNTIL: AtomicI64 = AtomicI64::new(0);
/// Tavily rate limits and auth failures use the same cooldown policy.
static TAVILY_DEAD_UNTIL: AtomicI64 = AtomicI64::new(0);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceLink {
    pub title: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub snippet: String,
}

pub fn schema() -> Value {
    static BUILTINS: OnceLock<Value> = OnceLock::new();
    let builtins = BUILTINS.get_or_init(|| json!([
        {
            "type": "function",
            "function": {
                "name": "web_search",
                "description": "Search the web for fresh information: news, prices, patches, release notes, changelogs, versions, game release dates, PC builds and specs, and whether a named project/build/version is still alive and current. Use the current user message; translate game and tech queries to English. For follow-up questions naming a specific project/build/version, search that exact name in THIS turn instead of answering from memory or reusing an older summary. NEVER use for finding/playing music, tracks, artists or playlists - call play_music or mcp__spotify__play instead. For GitHub projects, releases, changelogs and version numbers, results automatically include official GitHub release notes first - prefer those over blog snippets and never open browser tabs for research; if the returned GitHub release already contains the full changelog body, do not call fetch_page for the same URL. Prefer one well-targeted query (up to two distinct searches per turn when verifying separate names); use fetch_page only for a specific authoritative URL when snippets are insufficient.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "query": {"type": "string", "description": "Search query"}
                    },
                    "required": ["query"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "open_app",
                "description": "Open an application or site. apps.json aliases are tried first, then apps discovered from Start Menu and Windows App Paths. Empty name or 'list' lists known apps; partial/typo names are fuzzy-matched. When the user asks to open an app on a specific monitor, pass monitor here to launch, move and focus it in one call instead of chaining separate window_control rounds.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "name": {"type": "string", "description": "Application name/alias, or empty/'list' to list apps"},
                        "monitor": {"type": "integer", "description": "Optional 1-based monitor index; move the launched app window there and focus it"}
                    },
                    "required": []
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "window_control",
                "description": "Inspect or control desktop windows: active, list, list_monitors, focus, minimize, minimize_all, maximize, restore, close, move_to_monitor, tile/snap. close only when explicitly asked. query matches title, process, or localized app alias (e.g. Проводник -> explorer.exe); monitor is 1-based; layout selects a work-area region. Moving/tiling brings the window to the foreground; do not call a separate focus action afterwards.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "action": {"type": "string", "enum": ["active", "list", "list_monitors", "focus", "minimize", "minimize_all", "maximize", "restore", "close", "move_to_monitor", "tile", "snap"]},
                        "query": {"type": "string", "description": "Window title or process substring; required except active/list/list_monitors/minimize_all"},
                        "monitor": {"type": "integer", "description": "1-based monitor index; optional for tile/snap, required for move_to_monitor"},
                        "layout": {"type": "string", "enum": ["full", "left_half", "right_half", "top_left", "top_right", "bottom_left", "bottom_right"], "description": "Work-area layout; default full"},
                        "maximize": {"type": "boolean", "description": "Maximize after placing the window"}
                    },
                    "required": ["action"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "clipboard",
                "description": "Read or write the Windows clipboard as UTF-8 text. Use only when the user asks to copy/paste or inspect clipboard contents.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "action": {"type": "string", "enum": ["read", "write"]},
                        "text": {"type": "string", "description": "Text to write; required for action=write"}
                    },
                    "required": ["action"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "system_info",
                "description": "Report CPU usage/cores, RAM used/total, disk free/total per volume, and top processes by memory/CPU. focus=all (default), processes, or disks.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "focus": {"type": "string", "enum": ["all", "processes", "disks"]}
                    },
                    "required": []
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "pc_map",
                "description": "Fast local PC map: overview (environment passport), windows with monitor index, monitors, installed apps, configured folders, or macros. Optional filter narrows windows/apps/folders/macros. action=rescan regenerates pc_map.json.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "scope": {"type": "string", "enum": ["overview", "windows", "monitors", "apps", "folders", "macros"]},
                        "filter": {"type": "string", "description": "Optional substring filter for scope=windows/apps/folders/macros"},
                        "action": {"type": "string", "enum": ["rescan"], "description": "Regenerate pc_map.json from the current PC"}
                    },
                    "required": []
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "play_music",
                "description": "Universal Spotify playback for any title: searches tracks first (market=from_token, highest popularity, user's library/Liked/recent priority), then artist/album, and a playlist only when the user explicitly says 'плейлист'/'playlist' or nothing else matched. Handles Russian/Latin transliteration and phrases like 'X — это Y' or 'трек X артиста Y'. Do NOT use for a track from the user's local playlist — use play_playlist_track for those. For albums set album=true. Do NOT use for queue requests ('в очередь', 'после этого') — use spotify_queue. Do NOT search 'AI DJ', 'Automix' or 'Crossfade' as music — use spotify_control. Use only names from the current user message; never invent a track title.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "query": {"type": "string", "description": "Track, artist or album name from the CURRENT user message (or the full music phrase)"},
                        "artist": {"type": "string", "description": "Artist name when the user names it separately (e.g. 'X — это Y', 'трек X артиста Y')"},
                        "album": {"type": "boolean", "description": "true when the user asks for an album (альбом), false for a track or artist"}
                    },
                    "required": ["query"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "play_playlist",
                "description": "Play a Spotify playlist by name, including the user's own playlists with local music. Use when the user explicitly says 'плейлист'/'playlist' or names a configured local playlist. For a bare title without the word playlist, use play_music (its universal resolver searches tracks/artists before playlists).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "query": {"type": "string", "description": "Playlist name or a close phrase from the current user message"}
                    },
                    "required": ["query"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "play_playlist_track",
                "description": "Play a specific track from a named Spotify playlist, including local files. Use only when the user explicitly names the track. If the track is not named ('какую-нибудь', 'любую', 'другую'), use play_playlist instead and never invent a title.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "playlist": {"type": "string", "description": "Playlist name as stated by the user or defined in user context"},
                        "track": {"type": "string", "description": "Track name explicitly named by the user"}
                    },
                    "required": ["playlist", "track"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "play_set",
                "description": "Build a curated Spotify set from a natural-language brief: mood, genre, occasion, 'подбери музыку', 'сделай подборку', 'диджей-сет', 'фулл песни артиста', 'микс A и B', 'похожее на X'. Whenever the user names one or more artists ('подборка треков A и B', 'микс A и B', 'сет артиста'), ALWAYS pass mode=artist and artists=[exact artist names] (artist=first name is kept for compatibility); the tool builds the set strictly from those artists' catalogs and ignores candidates, so never add other artists or invented tracks. For mood/genre/occasion without named artists pass 10-20 real candidate tracks in 'Artist - Title' form; the tool validates each and drops wrong/nonexistent matches. Set queue_only=true for 'запланируй/в очередь/после этого/не включай сейчас' so playback is not interrupted. Set era=old for 'старые песни' and era=new for 'новые'. Do NOT use for a single specific track, album, or an existing user playlist.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "brief": {"type": "string", "description": "The user's request, mood, genre, or occasion"},
                        "mode": {"type": "string", "enum": ["auto", "artist", "mood"], "description": "artist when one or more artists are named; mood/auto for a curated brief without named artists"},
                        "artist": {"type": "string", "description": "Artist name when a single artist is named (kept for compatibility; may be comma/и separated)"},
                        "artists": {"type": "array", "items": {"type": "string"}, "description": "One or more exact Spotify artist names for an artist-only set or mix, e.g. ['Artist One','Artist Two']; REQUIRED with mode=artist when several artists are named"},
                        "candidates": {"type": "array", "items": {"type": "string"}, "description": "Only for mood/auto sets without named artists: 10-20 real tracks 'Artist - Title' that fit the brief; ignored when artists are given"},
                        "count": {"type": "integer", "description": "Number of tracks, 3-50; default 12"},
                        "shuffle": {"type": "boolean", "description": "Shuffle the resulting set; default true"},
                        "queue_only": {"type": "boolean", "description": "Only add tracks to the queue; do not start playback. Use for planning/queue requests."},
                        "era": {"type": "string", "enum": ["any", "old", "new"], "description": "Release era filter; old = older than about three years, new = recent."},
                        "year_max": {"type": "integer", "description": "Optional year boundary for era=old (latest year) or era=new (earliest year)."}
                    },
                    "required": ["brief"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "spotify_queue",
                "description": "Add a track to the Spotify playback queue ('в очередь', 'после этого трека', 'следующим') or show the upcoming queue. Do NOT use play_music for queue requests.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "action": {"type": "string", "enum": ["add", "list"]},
                        "query": {"type": "string", "description": "Track and artist to add; required when action is add"}
                    },
                    "required": ["action"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "spotify_control",
                "description": "Control current Spotify playback: pause, resume, next, previous, volume, shuffle, repeat, seek, show current track, or handle client-only modes (AI DJ, Automix, Crossfade, Smart Shuffle). Use this instead of play_music for control commands.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "command": {
                            "type": "string",
                            "enum": [
                                "pause", "resume", "next", "prev", "volume",
                                "shuffle_on", "shuffle_off", "repeat_track",
                                "repeat_context", "repeat_off", "seek", "current",
                                "ai_dj", "automix", "crossfade", "smart_shuffle"
                            ]
                        },
                        "value": {"type": "integer", "description": "volume 0..100 or seek position in seconds"}
                    },
                    "required": ["command"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "spotify_dj",
                "description": "Send a natural-language request to Spotify AI DJ: mood, genre, artist or activity ('AI DJ, включи что-то бодрое', 'jazz for dinner'). Use this when the user addresses the DJ or asks to change the vibe. Do not use play_music for DJ requests.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "prompt": {"type": "string", "description": "The user's DJ request, e.g. 'что-то бодрое' or 'jazz for dinner'"}
                    },
                    "required": ["prompt"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "spotify_ai_dj_prompt",
                "description": "Send a request to the REAL Spotify AI DJ inside a background Android emulator via ADB. ALWAYS translate Russian/non-English requests into a short natural English ASCII prompt (max 120 chars). Use action=start to launch DJ, action=request with prompt_en, action=switch_it_up to change the vibe. Do not use play_music for AI DJ requests.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "action": {"type": "string", "enum": ["start", "request", "switch_it_up"]},
                        "prompt_en": {"type": "string", "description": "English ASCII-only DJ prompt, required for action=request"},
                        "play_on_pc": {"type": "boolean", "description": "After the action, transfer playback to the desktop PC via Spotify Connect"}
                    },
                    "required": ["action"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "spotify_devices",
                "description": "List Spotify Connect devices or transfer playback to the PC, phone, or a device by name.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "action": {"type": "string", "enum": ["list", "transfer"]},
                        "target": {"type": "string", "description": "pc, phone, or device name; required for transfer"}
                    },
                    "required": ["action"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "read_file",
                "description": "Read a text file (project file, log, config, source code) from the user's computer. Paths are relative to the allowed root or absolute inside it.",
                "parameters": {
                    "type": "object",
                    "properties": {"path": {"type": "string"}},
                    "required": ["path"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "write_file",
                "description": "Create or completely replace a text file on the user's computer (max 100 KB). Use when the user asks to change or create a file.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string"},
                        "content": {"type": "string"}
                    },
                    "required": ["path", "content"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "list_dir",
                "description": "List files and folders in a directory on the user's computer.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string", "description": "Directory path; empty for the allowed root"}
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "run_command",
                "description": "Run a shell command on the user's computer (git, docker, curl, build, tests, Windows settings). Default shell is PowerShell, executed via -EncodedCommand; use shell=cmd for batch syntax. 30 s timeout; the Services settings may require user confirmation or restrict commands to safe ones. Use only when the user asks to execute something and report the output briefly.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "command": {"type": "string"},
                        "cwd": {"type": "string", "description": "Working directory, optional"},
                        "shell": {"type": "string", "enum": ["powershell", "cmd"], "description": "Execution shell; default powershell"}
                    },
                    "required": ["command"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "open_url",
                "description": "Open an http/https URL in the default browser or in a specific browser requested by the user. Use ONLY when the user explicitly asks to open a site or page. Pass the exact URL from the user's message or verified search/tool results; never construct a GitHub repository URL or page slug from a spoken name. If the URL is unknown, search first. Every URL is checked before launch; a returned error means the page was not opened and must be reported honestly. If the user names a browser ('в браузере Brave/Chrome/Firefox/Edge'), pass the browser parameter and do NOT call open_app for the browser first. If the user asks to open the page on a specific monitor or as the active window, pass monitor (and optionally focus=true) here: the tool waits for the browser window, moves it and focuses it in the same call instead of separate window_control rounds. Never use open_url to search, verify facts, show source links, or look up/play music — use web_search/fetch_page for research and play_music/mcp__spotify__play for music.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "url": {"type": "string", "description": "http/https URL to open"},
                        "browser": {"type": "string", "description": "Optional browser name/alias when explicitly requested, e.g. brave, chrome, firefox, msedge, yandex. Omit for the system default browser."},
                        "monitor": {"type": "integer", "description": "Optional 1-based monitor index; move/focus the opened browser window there in the same call"},
                        "focus": {"type": "boolean", "description": "Focus the opened browser window (also done automatically when monitor is set)"}
                    },
                    "required": ["url"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "audio_output",
                "description": "List Windows audio output devices, switch the output device, or get/set output volume. Use for 'переключи звук на наушники', 'выведи Spotify на колонки', 'громкость колонок 40', 'какая громкость системы'. For assistant voice volume use target='jarvis'.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "action": {"type": "string", "enum": ["list", "set", "volume", "get_volume"]},
                        "target": {"type": "string", "description": "'system' for all apps, an app/process name, or 'jarvis' for assistant TTS volume"},
                        "device": {"type": "string", "description": "Device keyword or exact name: headphones, speakers, наушники, колонки, EDIFIER...; omit for default"},
                        "value": {"type": "integer", "minimum": 0, "maximum": 100, "description": "Volume percent 0..100 for action=volume"}
                    },
                    "required": ["action"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "media_control",
                "description": "Control whatever media is playing on this PC via Windows SMTC: Spotify, browser/YouTube, or a desktop player. Use now_playing to see the current track and app; play/pause/toggle/next/previous control the active session instantly without Spotify CLI.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "action": {"type": "string", "enum": ["now_playing", "play", "pause", "toggle", "next", "previous"]}
                    },
                    "required": ["action"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "see_screen",
                "description": "Look at the active window or the whole screen and answer a question about what is visible. Use ONLY when the user asks what is on the screen/window, asks for help with a visible error, or asks to read something on screen.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "target": {"type": "string", "enum": ["active_window", "screen"], "description": "active_window (default) or the whole primary screen"},
                        "question": {"type": "string", "description": "What to inspect or explain; empty for a general description"}
                    },
                    "required": []
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "fetch_page",
                "description": "Fetch a full web page and return readable plain text (up to ~6000 chars). Use when a specific authoritative page (official GitHub release/changelog, docs, article) is needed to answer accurately; do not use for music lookup and do not open browser tabs for this.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "url": {"type": "string", "description": "http:// or https:// URL"}
                    },
                    "required": ["url"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "memory",
                "description": "Long-term user memory that survives restarts: save durable facts, search/list them, or delete by id. Do not store passwords, API keys or one-off trivia.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "action": {"type": "string", "enum": ["save", "search", "list", "delete"]},
                        "category": {"type": "string", "description": "Short category: project, preference, person, general"},
                        "content": {"type": "string", "description": "Fact to remember; required for save"},
                        "query": {"type": "string", "description": "Search text; empty lists recent memories"},
                        "id": {"type": "integer", "description": "Memory id for delete"},
                        "limit": {"type": "integer", "description": "Max results, default 12"}
                    },
                    "required": ["action"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "notes",
                "description": "Quick voice notes: add, list, mark done, or delete by id.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "action": {"type": "string", "enum": ["add", "list", "done", "delete"]},
                        "content": {"type": "string", "description": "Note text; required for add"},
                        "id": {"type": "integer", "description": "Note id for done/delete"}
                    },
                    "required": ["action"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "timers",
                "description": "Timers and reminders with spoken alerts in voice mode. set_timer uses duration_secs; set_reminder uses at_local as HH:MM or YYYY-MM-DD HH:MM; list shows active reminders; cancel takes id.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "action": {"type": "string", "enum": ["set_timer", "set_reminder", "list", "cancel"]},
                        "duration_secs": {"type": "integer", "description": "Seconds from now; required for set_timer"},
                        "at_local": {"type": "string", "description": "Local time: HH:MM or YYYY-MM-DD HH:MM"},
                        "label": {"type": "string", "description": "What to remind about / timer name"},
                        "id": {"type": "integer", "description": "Reminder id for cancel"}
                    },
                    "required": ["action"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "get_weather",
                "description": "Current weather in a city. Precise and fast, prefer it over web_search for weather.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "city": {"type": "string", "description": "City name, e.g. Moscow"}
                    },
                    "required": ["city"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "get_time",
                "description": "Current local date and time.",
                "parameters": {"type": "object", "properties": {}}
            }
        }
    ]));

    let mcp = crate::mcp::schemas();
    if mcp.is_empty() {
        return builtins.clone();
    }
    let mut tools = builtins.clone();
    if let Some(list) = tools.as_array_mut() {
        list.extend(mcp);
    }
    tools
}

/// Whether a tool is allowed by the given Services settings. Unknown names
/// and MCP tools stay enabled so dynamic servers keep working.
pub fn service_tool_allowed(services: &crate::config::ServicesSettings, name: &str) -> bool {
    if name.starts_with("mcp__") {
        return true;
    }
    match name {
        "see_screen" => services.vision,
        "memory" | "notes" => services.memory,
        "web_search" | "fetch_page" | "get_weather" => services.web_search,
        "clipboard" => services.clipboard,
        "timers"
        | "media_control"
        | "audio_output"
        | "play_music"
        | "play_playlist"
        | "play_playlist_track"
        | "play_set"
        | "spotify_queue"
        | "spotify_control"
        | "spotify_dj"
        | "spotify_ai_dj_prompt"
        | "spotify_devices" => services.media,
        "run_command" => services.shell,
        _ => true,
    }
}

pub fn tool_enabled(cfg: &Config, name: &str) -> bool {
    service_tool_allowed(&cfg.app_settings.services, name)
}

/// Tool schema filtered by the enabled Services toggles.
pub fn schema_for(cfg: &Config) -> Value {
    let all = schema();
    let Some(items) = all.as_array() else {
        return all;
    };
    Value::Array(
        items
            .iter()
            .filter(|item| {
                let name = item["function"]["name"].as_str().unwrap_or("");
                tool_enabled(cfg, name)
            })
            .cloned()
            .collect(),
    )
}

#[derive(Debug, Clone, Default)]
pub struct ToolExecOutcome {
    pub output: String,
    pub sources: Vec<SourceLink>,
    pub duration_ms: u64,
    pub capture_ms: Option<u64>,
    pub vision_http_ms: Option<u64>,
}

pub async fn execute(client: &reqwest::Client, cfg: &Config, name: &str, raw_args: &str) -> String {
    execute_timed(client, cfg, name, raw_args).await.output
}

pub async fn execute_timed(
    client: &reqwest::Client,
    cfg: &Config,
    name: &str,
    raw_args: &str,
) -> ToolExecOutcome {
    let started = Instant::now();
    let args: Value = serde_json::from_str(raw_args).unwrap_or_else(|_| json!({}));

    if !tool_enabled(cfg, name) {
        return ToolExecOutcome {
            output: format!("Ошибка инструмента {name}: возможность отключена в настройках."),
            sources: Vec::new(),
            duration_ms: started.elapsed().as_millis().max(1) as u64,
            capture_ms: None,
            vision_http_ms: None,
        };
    }

    if let Some(result) = crate::mcp::call(name, &args).await {
        let output = match result {
            Ok(text) => text,
            Err(err) => format!("Ошибка инструмента {name}: {err:#}"),
        };
        return ToolExecOutcome {
            output,
            sources: Vec::new(),
            duration_ms: started.elapsed().as_millis().max(1) as u64,
            capture_ms: None,
            vision_http_ms: None,
        };
    }

    if name == "see_screen" {
        let (result, capture_ms, vision_http_ms) = see_screen_timed(
            client,
            cfg,
            args["target"].as_str().unwrap_or("active_window"),
            args["question"].as_str().unwrap_or(""),
        )
        .await;
        let output = match result {
            Ok(text) => text,
            Err(err) => format!("Ошибка инструмента {name}: {err:#}"),
        };
        return ToolExecOutcome {
            output,
            sources: Vec::new(),
            duration_ms: started.elapsed().as_millis().max(1) as u64,
            capture_ms,
            vision_http_ms,
        };
    }

    let result = match name {
        "web_search" => {
            web_search_with_context(
                client,
                cfg,
                args["query"].as_str().unwrap_or(""),
                args["user_query"].as_str().unwrap_or(""),
            )
            .await
        }
        "open_app" => {
            open_app(
                cfg,
                args["name"].as_str().unwrap_or(""),
                args["monitor"].as_u64().map(|value| value as u32),
            )
            .await
        }
        "window_control" => {
            window_control(
                args["action"].as_str().unwrap_or("active"),
                args["query"].as_str().unwrap_or(""),
                args["monitor"].as_u64().map(|value| value as u32),
                args["layout"].as_str().unwrap_or("full"),
                args["maximize"].as_bool().unwrap_or(false),
            )
            .await
        }
        "clipboard" => {
            clipboard(
                args["action"].as_str().unwrap_or("read"),
                args["text"].as_str().unwrap_or(""),
            )
            .await
        }
        "system_info" => system_info_tool(args["focus"].as_str().unwrap_or("all")).await,
        "pc_map" => {
            pc_map_tool(
                cfg,
                args["scope"].as_str().unwrap_or("overview"),
                args["filter"].as_str().unwrap_or(""),
                args["action"].as_str().unwrap_or(""),
            )
            .await
        }
        "play_music" => {
            play_music(
                args["query"].as_str().unwrap_or(""),
                args["artist"].as_str().unwrap_or(""),
                args["album"].as_bool().unwrap_or(false),
                args["user_query"].as_str().unwrap_or(""),
            )
            .await
        }
        "play_playlist" => {
            play_playlist(
                args["query"]
                    .as_str()
                    .or_else(|| args["playlist"].as_str())
                    .unwrap_or(""),
                args["user_query"].as_str().unwrap_or(""),
            )
            .await
        }
        "play_playlist_track" => {
            play_playlist_track(
                args["playlist"].as_str().unwrap_or(""),
                args["track"].as_str().unwrap_or(""),
            )
            .await
        }
        "play_set" => play_set(&args).await,
        "spotify_queue" => {
            spotify_queue(
                args["action"].as_str().unwrap_or("add"),
                args["query"].as_str().unwrap_or(""),
                args["user_query"].as_str().unwrap_or(""),
            )
            .await
        }
        "spotify_control" => {
            spotify_control(
                args["command"].as_str().unwrap_or(""),
                args["value"].as_i64(),
            )
            .await
        }
        "spotify_dj" => spotify_dj(args["prompt"].as_str().unwrap_or("")).await,
        "spotify_ai_dj_prompt" => {
            let bridge = crate::android_dj::AndroidDjBridge::from_env();
            let action = args["action"].as_str().unwrap_or("request");
            let prompt = args["prompt_en"].as_str().unwrap_or("");
            let result = match action {
                "start" => bridge.start_dj().await,
                "switch_it_up" => bridge.switch_it_up().await,
                _ => bridge.send_prompt(prompt).await,
            };

            let result = match result {
                Ok(message) => Ok(message),
                Err(err) => {
                    eprintln!("android_dj: {err}");
                    match action {
                        "request" if !prompt.trim().is_empty() => spotify_dj(prompt).await,
                        "start" => spotify_control("ai_dj", None).await,
                        _ => Err(err),
                    }
                }
            };

            if args["play_on_pc"].as_bool().unwrap_or(false) {
                tokio::time::sleep(Duration::from_millis(1200)).await;
                let _ = spotify_devices("transfer", "pc").await;
            }
            result
        }
        "spotify_devices" => {
            spotify_devices(
                args["action"].as_str().unwrap_or("list"),
                args["target"].as_str().unwrap_or(""),
            )
            .await
        }
        "read_file" => read_file(cfg, args["path"].as_str().unwrap_or("")),
        "write_file" => write_file(
            cfg,
            args["path"].as_str().unwrap_or(""),
            args["content"].as_str().unwrap_or(""),
        ),
        "list_dir" => list_dir(cfg, args["path"].as_str().unwrap_or("")),
        "run_command" => {
            run_command(
                cfg,
                args["command"].as_str().unwrap_or(""),
                args["cwd"].as_str().unwrap_or(""),
                args["shell"].as_str().unwrap_or("powershell"),
            )
            .await
        }
        "open_url" => {
            open_url(
                client,
                cfg,
                args["url"].as_str().unwrap_or(""),
                args["browser"].as_str().unwrap_or(""),
                args["monitor"].as_u64().map(|value| value as u32),
                args["focus"].as_bool().unwrap_or(false),
            )
            .await
        }
        "audio_output" => {
            run_audio_output(
                cfg,
                args["action"].as_str().unwrap_or("list"),
                args["target"].as_str().unwrap_or("system"),
                args["device"].as_str().unwrap_or(""),
                args["value"].as_i64(),
            )
            .await
        }
        "media_control" => media_control(args["action"].as_str().unwrap_or("now_playing")).await,
        "fetch_page" => fetch_page(args["url"].as_str().unwrap_or("")).await,
        "memory" => memory_tool(&args),
        "notes" => notes_tool(&args),
        "timers" => timers_tool(&args),
        "get_weather" => get_weather(client, args["city"].as_str().unwrap_or("")).await,
        "get_time" => Ok(get_time()),
        other => Err(anyhow::anyhow!("unknown tool: {other}")),
    };

    let sources = if name == "web_search" {
        result
            .as_ref()
            .map(|text| extract_sources(text))
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    let output = match result {
        Ok(text) => text,
        Err(err) => format!("Ошибка инструмента {name}: {err:#}"),
    };
    ToolExecOutcome {
        output,
        sources,
        duration_ms: started.elapsed().as_millis().max(1) as u64,
        capture_ms: None,
        vision_http_ms: None,
    }
}

/// SoundVolumeView and the CSV read are blocking; keep them off the async
/// worker so tool calls do not stall the voice/LLM loop.
async fn run_audio_output(
    cfg: &Config,
    action: &str,
    target: &str,
    device: &str,
    value: Option<i64>,
) -> Result<String> {
    let cfg = cfg.clone();
    let action = action.to_string();
    let target = target.to_string();
    let device = device.to_string();
    tokio::task::spawn_blocking(move || {
        crate::audio_output::run(&cfg, &action, &target, &device, value)
    })
    .await
    .context("audio_output task failed")?
}

async fn tavily_search(client: &reqwest::Client, cfg: &Config, query: &str) -> Option<Vec<String>> {
    let key = crate::secrets::get(&cfg.db_path, crate::secrets::TAVILY_API_KEY)
        .or_else(|| cfg.tavily_api_key.clone())?;

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    if now < TAVILY_DEAD_UNTIL.load(Ordering::Relaxed) {
        return None;
    }

    match tokio::time::timeout(Duration::from_secs(5), tavily_request(client, &key, query)).await {
        Ok(Ok(lines)) => Some(lines),
        Ok(Err(err)) => {
            eprintln!("Tavily: {err}");
            None
        }
        Err(_) => {
            eprintln!("Tavily: таймаут 5 с");
            None
        }
    }
}

async fn tavily_request(client: &reqwest::Client, key: &str, query: &str) -> Result<Vec<String>> {
    let response = client
        .post("https://api.tavily.com/search")
        .header(reqwest::header::AUTHORIZATION, format!("Bearer {key}"))
        .json(&serde_json::json!({
            "query": query,
            "search_depth": "basic",
            "max_results": 6,
            "include_answer": false,
            "include_raw_content": false
        }))
        .send()
        .await?;

    if !response.status().is_success() {
        let status = response.status();
        let cooldown = if status.is_server_error() || status.as_u16() == 408 {
            180
        } else {
            900
        };
        let until = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0)
            + cooldown;
        TAVILY_DEAD_UNTIL.store(until, Ordering::Relaxed);
        let text = response.text().await.unwrap_or_default();
        anyhow::bail!("HTTP {status}: {}", truncate(&text, 200));
    }

    let value: Value = response.json().await?;
    Ok(tavily_lines(&value))
}

fn result_date(value: &Value) -> Option<String> {
    [
        "published_date",
        "publishedDate",
        "published_at",
        "publishedAt",
        "date",
    ]
    .iter()
    .find_map(|key| {
        value
            .get(*key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|date| !date.is_empty())
    })
    .map(|date| truncate(date, 40))
}

/// Prefix a snippet with the provider's publication date (when available)
/// so the model can prefer fresh sources and avoid citing stale pages as the
/// latest version.
fn dated_snippet(item: &Value, snippet: &str, max_chars: usize) -> String {
    let snippet = snippet.trim();
    match (result_date(item), snippet.is_empty()) {
        (Some(date), true) => format!("[{date}]"),
        (Some(date), false) => format!("[{date}] {}", truncate(snippet, max_chars)),
        (None, false) => truncate(snippet, max_chars),
        (None, true) => String::new(),
    }
}

fn tavily_lines(value: &Value) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(items) = value["results"].as_array() {
        for item in items.iter().take(6) {
            let title = item["title"].as_str().unwrap_or("").trim();
            let url = item["url"].as_str().unwrap_or("").trim();
            if title.is_empty() || url.is_empty() {
                continue;
            }
            let snippet = item["content"].as_str().unwrap_or("").trim();
            let mut line = format!("{}. {} - {}", out.len() + 1, title, url);
            let snippet = dated_snippet(item, snippet, 220);
            if !snippet.is_empty() {
                line.push_str(&format!("\n   {snippet}"));
            }
            out.push(line);
        }
    }
    out
}

/// Providers separate `Title` and `URL` with a dash. Older/other providers
/// use an em/en dash (UTF-8) rather than the ASCII hyphen, so split on any of
/// them; otherwise valid results were shown as "nothing found".
fn split_result_line(line: &str) -> Option<(&str, &str)> {
    for separator in [" - http", " — http", " – http"] {
        if let Some(position) = line.rfind(separator) {
            let url_start = position + separator.len() - 4;
            let url = line[url_start..].trim();
            if !(url.starts_with("http://") || url.starts_with("https://")) {
                continue;
            }
            let Some(url) = url.split_whitespace().next() else {
                continue;
            };
            return Some((line[..position].trim(), url));
        }
    }
    None
}

/// Search results from every provider use the same `N. Title - URL` line
/// format with an optional indented snippet line, so the UI can show live
/// source previews while the model is still thinking.
pub fn extract_sources(output: &str) -> Vec<SourceLink> {
    let mut seen = HashSet::new();
    let mut sources = Vec::new();
    let lines: Vec<&str> = output.lines().collect();
    let mut index = 0;

    while index < lines.len() {
        let raw_line = lines[index];
        index += 1;
        let line = raw_line.trim();
        let Some((title_part, url)) = split_result_line(line) else {
            continue;
        };
        let url = url.to_string();
        if !seen.insert(url.clone()) {
            continue;
        }

        let mut title = title_part;
        if let Some(dot) = title.find(". ")
            && title[..dot].chars().all(|c| c.is_ascii_digit())
        {
            title = title[dot + 2..].trim();
        }
        let mut snippet = String::new();
        if let Some(next) = lines.get(index) {
            let trimmed = next.trim();
            if !trimmed.is_empty()
                && split_result_line(trimmed).is_none()
                && (next.starts_with(' ') || next.starts_with('\t'))
            {
                snippet = trimmed.chars().take(240).collect();
                index += 1;
            }
        }
        sources.push(SourceLink {
            title: if title.is_empty() {
                url.clone()
            } else {
                title.to_string()
            },
            url,
            snippet,
        });
        if sources.len() >= 8 {
            break;
        }
    }

    sources
}

/// Wigolo (https://github.com/KnockOutEZ/wigolo) local-first search engine.
/// Prefer a running REST daemon on loopback, then the local CLI/script or the
/// cached/`npx` npm package. Output is normalized to the same `N. Title - URL`
/// format used by all other providers.
fn wigolo_lines(value: &Value) -> Vec<String> {
    let Some(items) = value.get("results").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items.iter().take(8) {
        let title = item["title"].as_str().unwrap_or("").trim();
        let url = item["url"].as_str().unwrap_or("").trim();
        if title.is_empty() || !(url.starts_with("http://") || url.starts_with("https://")) {
            continue;
        }
        let snippet = item["snippet"]
            .as_str()
            .or_else(|| item["excerpt"].as_str())
            .or_else(|| item["description"].as_str())
            .unwrap_or("")
            .trim();
        let mut line = format!("{}. {} - {}", out.len() + 1, title, url);
        let snippet = dated_snippet(item, snippet, 260);
        if !snippet.is_empty() {
            line.push_str(&format!("\n   {snippet}"));
        }
        out.push(line);
    }
    out
}

async fn wigolo_search_http(
    client: &reqwest::Client,
    base_url: &str,
    query: &str,
) -> Result<Vec<String>> {
    let url = format!("{}/v1/search", base_url.trim_end_matches('/'));
    let response = client
        .post(&url)
        .timeout(Duration::from_secs(12))
        .json(&json!({
            "query": query,
            "max_results": 6,
            "search_depth": "fast"
        }))
        .send()
        .await?;
    let status = response.status();
    let text = response.text().await?;
    if !status.is_success() {
        anyhow::bail!("wigolo HTTP {status}: {}", truncate(&text, 200));
    }
    let value: Value = serde_json::from_str(&text).context("wigolo: invalid JSON response")?;
    Ok(wigolo_lines(&value))
}

fn wigolo_script_from_bin(raw: &str) -> Option<(String, Vec<String>)> {
    let path = PathBuf::from(raw);
    let ext = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if matches!(ext.as_str(), "js" | "mjs" | "cjs") {
        return Some(("node".to_string(), vec![path.to_string_lossy().to_string()]));
    }
    if ext == "cmd" || ext == "bat" {
        // npx/npm shims live in node_modules/.bin; resolve the real script so
        // queries with spaces/quotes never pass through cmd.exe parsing.
        if let Some(bin_dir) = path.parent()
            && let Some(node_modules) = bin_dir.parent()
        {
            let script = node_modules.join("wigolo").join("dist").join("index.js");
            if script.is_file() {
                return Some((
                    "node".to_string(),
                    vec![script.to_string_lossy().to_string()],
                ));
            }
        }
        return None;
    }
    if path.is_file() {
        return Some((path.to_string_lossy().to_string(), Vec::new()));
    }
    None
}

fn npx_cache_wigolo_scripts() -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut roots = Vec::new();
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        roots.push(PathBuf::from(local).join("npm-cache").join("_npx"));
    }
    if let Ok(roaming) = std::env::var("APPDATA") {
        roots.push(PathBuf::from(roaming).join("npm-cache").join("_npx"));
    }
    if let Ok(profile) = std::env::var("USERPROFILE") {
        roots.push(PathBuf::from(profile).join(".npm").join("_npx"));
    }
    for root in roots {
        let Ok(entries) = std::fs::read_dir(root) else {
            continue;
        };
        for entry in entries.flatten() {
            let script = entry
                .path()
                .join("node_modules")
                .join("wigolo")
                .join("dist")
                .join("index.js");
            if script.is_file() {
                found.push(script);
            }
        }
    }
    found.sort_by_key(|path| {
        std::cmp::Reverse(path.metadata().and_then(|meta| meta.modified()).ok())
    });
    found
}

fn resolve_wigolo_cli(cfg: &Config) -> Option<(String, Vec<String>)> {
    if let Some(raw) = cfg.wigolo_bin.as_deref()
        && let Some(resolved) = wigolo_script_from_bin(raw)
    {
        return Some(resolved);
    }
    let mut scripts = Vec::new();
    let mut roots = vec![
        PathBuf::from("."),
        crate::config::app_dir(),
        std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| PathBuf::from(".")),
    ];
    if let Ok(cwd) = std::env::current_dir() {
        roots.push(cwd);
    }
    for root in roots {
        scripts.push(
            root.join("node_modules")
                .join("wigolo")
                .join("dist")
                .join("index.js"),
        );
        scripts.push(
            root.join("tools")
                .join("wigolo")
                .join("node_modules")
                .join("wigolo")
                .join("dist")
                .join("index.js"),
        );
    }
    scripts.extend(npx_cache_wigolo_scripts());
    for script in scripts {
        if script.is_file() {
            return Some((
                "node".to_string(),
                vec![script.to_string_lossy().to_string()],
            ));
        }
    }
    // Fallback: `npx -y wigolo@0.4.0` (requires Node >= 22 on PATH).
    Some((
        "npx.cmd".to_string(),
        vec!["--yes".to_string(), "wigolo@0.4.0".to_string()],
    ))
}

async fn wigolo_search_cli(cfg: &Config, query: &str) -> Result<Vec<String>> {
    let (program, mut args) = resolve_wigolo_cli(cfg).ok_or_else(|| {
        anyhow::anyhow!("wigolo CLI не найден; установите Node.js 22+ или задайте WIGOLO_BIN")
    })?;
    args.extend([
        "search".to_string(),
        query.to_string(),
        "--max-results=6".to_string(),
        "--json".to_string(),
    ]);
    let mut command = tokio::process::Command::new(&program);
    command
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .env("WIGOLO_TELEMETRY", "0");
    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW);
    let child = command
        .spawn()
        .with_context(|| format!("не удалось запустить wigolo ({program})"))?;
    let output = match tokio::time::timeout(Duration::from_secs(15), child.wait_with_output()).await
    {
        Ok(result) => result.context("wigolo: ошибка процесса")?,
        Err(_) => anyhow::bail!("wigolo: таймаут 15 с"),
    };
    let value: Value = serde_json::from_slice(&output.stdout).with_context(|| {
        let stderr = String::from_utf8_lossy(&output.stderr);
        format!(
            "wigolo: некорректный JSON (exit={}, stderr={})",
            output.status,
            truncate(stderr.trim(), 240)
        )
    })?;
    let lines = wigolo_lines(&value);
    if lines.is_empty() {
        let status = value["status"].as_str().unwrap_or("");
        let reason = value["reason"].as_str().unwrap_or("");
        if !status.is_empty() || !reason.is_empty() {
            anyhow::bail!("wigolo: status={status} {reason}");
        }
    }
    Ok(lines)
}

async fn wigolo_daemon_reachable(url: &str) -> bool {
    let Some(rest) = url.trim().strip_prefix("http://") else {
        return false;
    };
    let host_port = rest.split('/').next().unwrap_or("");
    if host_port.is_empty() {
        return false;
    }
    let addr = if host_port.contains(':') {
        host_port.to_string()
    } else {
        format!("{host_port}:80")
    };
    matches!(
        tokio::time::timeout(
            Duration::from_millis(200),
            tokio::net::TcpStream::connect(addr)
        )
        .await,
        Ok(Ok(_))
    )
}

async fn wigolo_search(client: &reqwest::Client, cfg: &Config, query: &str) -> Result<Vec<String>> {
    // Never block on a dead loopback port: probe quickly before POSTing.
    if !cfg.wigolo_url.trim().is_empty() && wigolo_daemon_reachable(&cfg.wigolo_url).await {
        match wigolo_search_http(client, &cfg.wigolo_url, query).await {
            Ok(lines) if !lines.is_empty() => return Ok(lines),
            Ok(_) => {}
            Err(err) => {
                if cfg.debug {
                    eprintln!("wigolo daemon: {err}");
                }
            }
        }
    }
    let started = Instant::now();
    let lines = wigolo_search_cli(cfg, query).await?;
    if cfg.debug {
        eprintln!(
            "wigolo cli: {} results in {}ms",
            lines.len(),
            started.elapsed().as_millis()
        );
    }
    Ok(lines)
}

async fn brightdata_search(
    client: &reqwest::Client,
    cfg: &Config,
    query: &str,
) -> Option<Vec<String>> {
    let key = crate::secrets::get(&cfg.db_path, crate::secrets::BRIGHTDATA_API_KEY)
        .or_else(|| cfg.brightdata_api_key.clone())?;

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    if now < BRIGHTDATA_DEAD_UNTIL.load(Ordering::Relaxed) {
        return None;
    }

    match tokio::time::timeout(
        Duration::from_secs(5),
        brightdata_request(client, &key, &cfg.brightdata_zone, query),
    )
    .await
    {
        Ok(Ok(lines)) => Some(lines),
        Ok(Err(err)) => {
            eprintln!("Bright Data: {err}");
            None
        }
        Err(_) => {
            eprintln!("Bright Data: таймаут 5 с");
            None
        }
    }
}

async fn brightdata_request(
    client: &reqwest::Client,
    key: &str,
    zone: &str,
    query: &str,
) -> Result<Vec<String>> {
    let cyrillic = query
        .chars()
        .any(|c| ('\u{0400}'..='\u{04FF}').contains(&c));
    let (hl, gl) = if cyrillic { ("ru", "ru") } else { ("en", "us") };
    let url = format!(
        "https://www.google.com/search?q={}&hl={hl}&gl={gl}",
        urlencoding::encode(query)
    );

    let response = client
        .post("https://api.brightdata.com/request")
        .header(reqwest::header::AUTHORIZATION, format!("Bearer {key}"))
        .json(&serde_json::json!({
            "zone": zone,
            "url": url,
            "format": "json",
            "data_format": "parsed_light"
        }))
        .send()
        .await?;

    if !response.status().is_success() {
        let status = response.status();
        if matches!(status.as_u16(), 400 | 401 | 403 | 404)
            || status.is_server_error()
            || status.as_u16() == 408
            || status.as_u16() == 429
        {
            // A 504 is common when Bright Data is slow. Retrying it in the
            // same turn only doubles latency; cool down and use the fallback
            // search engines immediately.
            let cooldown = if status.is_server_error() || status.as_u16() == 408 {
                180
            } else {
                900
            };
            let until = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0)
                + cooldown;
            BRIGHTDATA_DEAD_UNTIL.store(until, Ordering::Relaxed);
        }
        let text = response.text().await.unwrap_or_default();
        anyhow::bail!("HTTP {status}: {}", truncate(&text, 200));
    }

    let value: Value = response.json().await?;
    let mut payload = value.get("body").cloned().unwrap_or(value);
    if let Some(text) = payload.as_str() {
        payload = serde_json::from_str(text).unwrap_or(Value::Null);
    }

    let mut out = Vec::new();
    if let Some(items) = payload["organic"].as_array() {
        for item in items.iter().take(6) {
            let title = item["title"].as_str().unwrap_or("").trim();
            if title.is_empty() {
                continue;
            }

            let link = item["link"]
                .as_str()
                .or_else(|| item["url"].as_str())
                .unwrap_or("")
                .trim();
            let link = if link.starts_with('/') {
                format!("https://www.google.com{link}")
            } else {
                link.to_string()
            };

            let snippet = item["description"]
                .as_str()
                .or_else(|| item["snippet"].as_str())
                .unwrap_or("")
                .trim();

            let mut line = format!("{}. {} — {}", out.len() + 1, title, link);
            if !snippet.is_empty() {
                line.push_str(&format!("\n   {}", truncate(snippet, 220)));
            }
            out.push(line);
        }
    }

    Ok(out)
}

/// Whisper may write "7.42а" with a Cyrillic а; search engines only know 7.42a.
fn normalize_query(query: &str) -> String {
    static VERSION_CYR: OnceLock<Regex> = OnceLock::new();
    let re = VERSION_CYR.get_or_init(|| Regex::new(r"(?i)(\d+(?:\.\d+)+)([аб])").unwrap());
    re.replace_all(query, |caps: &regex::Captures| {
        let suffix = if &caps[2] == "а" || &caps[2] == "А" {
            "a"
        } else {
            "b"
        };
        format!("{}{}", &caps[1], suffix)
    })
    .to_string()
}

fn has_version(query: &str) -> bool {
    static VERSION: OnceLock<Regex> = OnceLock::new();
    VERSION
        .get_or_init(|| Regex::new(r"\d+\.\d+").unwrap())
        .is_match(query)
}

fn github_cache() -> &'static Mutex<HashMap<String, (Instant, Value)>> {
    static CACHE: OnceLock<Mutex<HashMap<String, (Instant, Value)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn looks_like_github_query(query: &str) -> bool {
    let lower = query.to_lowercase().replace('ё', "е");
    const HINTS: &[&str] = &[
        "github",
        "гитхаб",
        "релиз",
        "release notes",
        "changelog",
        "change log",
        "change-log",
        "что нового",
        "обнов",
        "сборк",
        "форк",
        "верси",
        "version",
        "актуальн",
        "последн",
        "статус",
        "status",
        "latest",
        "жив ли",
        "работает ли",
        "alive",
        "dead",
        "404",
    ];
    if HINTS.iter().any(|hint| lower.contains(hint)) {
        return true;
    }
    static VERSION: OnceLock<Regex> = OnceLock::new();
    VERSION
        .get_or_init(|| Regex::new(r"\b(?:\d{1,3}\.\d{1,3}(?:\.\d{1,3})?|0\d{2})\b").unwrap())
        .is_match(query)
}

fn github_explicit(query: &str) -> bool {
    let lower = query.to_lowercase().replace('ё', "е");
    [
        "github",
        "гитхаб",
        "репозитор",
        "changelog",
        "change log",
        "change-log",
    ]
    .iter()
    .any(|hint| lower.contains(hint))
}

fn github_version_tokens(query: &str) -> Vec<String> {
    static VERSION: OnceLock<Regex> = OnceLock::new();
    let regex = VERSION.get_or_init(|| {
        Regex::new(r"(?i)(?:^|[^\d])v?(\d{1,3}(?:\.\d{1,3}){1,3})(?:[^\d]|$)").unwrap()
    });
    let mut versions: Vec<String> = regex
        .captures_iter(query)
        .map(|capture| capture[1].to_string())
        .collect();
    // Spoken/Cyrillic "ноль семь три" or "073" should still match v0.7.3.
    for token in query.split(|ch: char| !ch.is_alphanumeric()) {
        if token.len() == 3
            && token.starts_with('0')
            && token.chars().all(|ch| ch.is_ascii_digit())
            && !versions.iter().any(|known| version_digits(known) == token)
        {
            versions.push(token.to_string());
        }
    }
    versions
}

fn version_digits(value: &str) -> String {
    value.chars().filter(|ch| ch.is_ascii_digit()).collect()
}

fn release_matches_version(release: &Value, versions: &[String]) -> bool {
    if versions.is_empty() {
        return false;
    }
    let haystack = format!(
        "{} {}",
        release["tag_name"].as_str().unwrap_or(""),
        release["name"].as_str().unwrap_or("")
    )
    .to_lowercase();
    let haystack_digits = version_digits(&haystack);
    versions.iter().any(|version| {
        let lower = version.to_lowercase();
        let digits = version_digits(&lower);
        haystack.contains(&lower)
            || (!digits.is_empty() && digits.len() >= 2 && haystack_digits.contains(&digits))
    })
}

fn clean_release_body(body: &str) -> String {
    static IMAGE: OnceLock<Regex> = OnceLock::new();
    static COMMENTS: OnceLock<Regex> = OnceLock::new();
    let image = IMAGE.get_or_init(|| Regex::new(r"!\[[^\]]*\]\([^)]*\)").unwrap());
    let comments = COMMENTS.get_or_init(|| Regex::new(r"(?s)<!--.*?-->").unwrap());
    let stripped = comments.replace_all(body, "");
    let stripped = image.replace_all(&stripped, "");
    let mut lines = Vec::new();
    let mut blank_run = 0;
    for line in stripped.lines() {
        let trimmed = line.trim_end();
        if trimmed.trim().is_empty() {
            blank_run += 1;
            if blank_run > 1 {
                continue;
            }
        } else {
            blank_run = 0;
        }
        lines.push(trimmed);
    }
    lines.join("\n").trim().to_string()
}

fn github_terms(query: &str) -> (Vec<String>, Vec<String>) {
    const STOP: &[&str] = &[
        "the", "and", "for", "with", "about", "what", "which", "when", "where", "who", "how",
        "why", "is", "are", "was", "were", "from", "this", "that", "please", "tell", "show",
        "find", "latest", "new", "current", "now",
    ];
    const PREFIX_STOP: &[&str] = &[
        "obnov", "sbork", "fork", "versi", "rasskazh", "naidi", "pokazh", "podskazh", "uznai",
        "sdelai", "pomogi", "what", "kako", "kakie", "chto", "gde", "kogda", "pochemu", "zachem",
        "pro", "dlya", "cherez", "posle", "perv", "otvet", "kratko", "korotko", "podrob", "punkt",
        "spisk", "uchti", "tolko", "imenno", "nuzhno", "mozhno", "davai", "pozhalu", "seichas",
        "teper", "prosto", "snachala", "potom", "eshche", "eshe", "vot", "tam", "tut", "tak",
        "vse", "vsyo",
    ];
    const BROAD: &[&str] = &[
        "pc",
        "windows",
        "linux",
        "android",
        "ios",
        "mod",
        "mods",
        "game",
        "games",
        "port",
        "ports",
        "launcher",
        "changelog",
        "change",
        "log",
        "logs",
        "release",
        "releases",
        "notes",
        "note",
        "patch",
        "patches",
        "update",
        "updated",
        "updates",
        "version",
        "versions",
        "github",
        "repo",
        "build",
        "builds",
        "hotfix",
        "fix",
        "fixes",
        "driver",
        "drivers",
        "beta",
        "alpha",
        "download",
        "install",
        "guide",
        "news",
        "fps",
        "dlss",
        "new",
    ];
    let prefix_stop = |token: &str| PREFIX_STOP.iter().any(|prefix| token.starts_with(prefix));
    let normalized = query.to_lowercase().replace('ё', "е");
    let mut all = Vec::new();
    let mut notable = Vec::new();
    for raw in normalized.split(|ch: char| !ch.is_alphanumeric() && ch != '.') {
        let token = raw.trim_matches('.');
        if token.chars().count() < 2 {
            continue;
        }
        if token.contains('.') && token.chars().all(|ch| ch.is_ascii_digit() || ch == '.') {
            continue;
        }
        if STOP.contains(&token)
            || prefix_stop(token)
            || BROAD.contains(&token)
            || token.chars().all(|ch| ch.is_ascii_digit())
        {
            continue;
        }
        let latin = pc_control::transliterate_ru(token);
        let latin = latin.trim().trim_matches('.').to_string();
        if latin.chars().count() < 2
            || STOP.contains(&latin.as_str())
            || prefix_stop(&latin)
            || BROAD.contains(&latin.as_str())
            || latin.chars().all(|ch| ch.is_ascii_digit())
        {
            continue;
        }
        if !all.contains(&latin) {
            all.push(latin.clone());
        }
        if token.chars().count() >= 3
            && !BROAD.contains(&token)
            && !BROAD.contains(&latin.as_str())
            && !notable.contains(&latin)
        {
            notable.push(latin);
        }
    }
    (all, notable)
}

async fn github_json(
    client: &reqwest::Client,
    cfg: &Config,
    url: &str,
    ttl: Duration,
) -> Option<Value> {
    if let Ok(cache) = github_cache().lock()
        && let Some((at, value)) = cache.get(url)
        && at.elapsed() < ttl
    {
        return Some(value.clone());
    }
    let mut request = client
        .get(url)
        .header(reqwest::header::USER_AGENT, "jarvis-rs/0.1")
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .timeout(Duration::from_secs(5));
    if let Ok(token) = std::env::var("GITHUB_TOKEN").or_else(|_| std::env::var("GH_TOKEN"))
        && !token.trim().is_empty()
    {
        request = request.header(
            reqwest::header::AUTHORIZATION,
            format!("Bearer {}", token.trim()),
        );
    }
    let response = request.send().await.ok()?;
    if !response.status().is_success() {
        if cfg.debug {
            eprintln!("github: HTTP {} for {url}", response.status());
        }
        return None;
    }
    let value: Value = response.json().await.ok()?;
    if let Ok(mut cache) = github_cache().lock() {
        cache.insert(url.to_string(), (Instant::now(), value.clone()));
    }
    Some(value)
}

fn github_search_url(query: &str, sort: Option<&str>, per_page: u8) -> String {
    let mut url = format!(
        "https://api.github.com/search/repositories?q={}&per_page={per_page}",
        urlencoding::encode(query)
    );
    if let Some(sort) = sort {
        url.push_str("&sort=");
        url.push_str(sort);
        url.push_str("&order=desc");
    }
    url
}

fn format_github_release(repo: &str, release: &Value) -> String {
    let tag = release["tag_name"].as_str().unwrap_or("").trim();
    let name = release["name"].as_str().unwrap_or("").trim();
    let url = release["html_url"].as_str().unwrap_or("").trim();
    let published: String = release["published_at"]
        .as_str()
        .unwrap_or("")
        .chars()
        .take(10)
        .collect();
    let body = clean_release_body(release["body"].as_str().unwrap_or(""));
    let label = if name.is_empty() {
        tag.to_string()
    } else if tag.is_empty() || name.to_lowercase().contains(&tag.to_lowercase()) {
        name.to_string()
    } else {
        format!("{name} ({tag})")
    };
    let suffix = if published.is_empty() {
        String::new()
    } else {
        format!(" ({published})")
    };
    let mut out = format!("GitHub Release · {repo} · {label}{suffix} - {url}\n");
    let flat: String = body.split_whitespace().collect::<Vec<_>>().join(" ");
    if !flat.is_empty() {
        out.push_str("   ");
        out.push_str(&truncate(&flat, 240));
        out.push('\n');
    }
    let chunk: String = body.chars().take(2200).collect();
    for line in chunk.lines() {
        let line = line.trim_end();
        if line.trim().is_empty() {
            continue;
        }
        out.push_str("  ");
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// GitHub-aware research helper for release/changelog/version queries.
/// Searches repositories, follows the best matching release notes (by version
/// when present) and returns prompt-ready lines with authoritative bodies.
async fn github_search(client: &reqwest::Client, cfg: &Config, query: &str) -> Option<Vec<String>> {
    if !looks_like_github_query(query) {
        return None;
    }
    let (all, notable) = github_terms(query);
    if all.is_empty() {
        return None;
    }
    let full_query = all.join(" ");
    let full_url = github_search_url(&full_query, None, 5);
    let fallback_url = (!notable.is_empty() && notable.join(" ") != full_query)
        .then(|| github_search_url(&format!("{} in:name", notable.join(" ")), Some("stars"), 3));
    let (full_result, fallback_result) = tokio::join!(
        github_json(client, cfg, &full_url, Duration::from_secs(300)),
        async {
            match fallback_url.as_deref() {
                Some(url) => github_json(client, cfg, url, Duration::from_secs(300)).await,
                None => None,
            }
        }
    );
    struct Repo {
        score: u64,
        full_name: String,
        description: String,
        html_url: String,
    }
    let mut repos: Vec<Repo> = Vec::new();
    let mut seen = HashSet::new();
    for value in [fallback_result, full_result].into_iter().flatten() {
        let Some(items) = value["items"].as_array() else {
            continue;
        };
        for item in items {
            let full_name = item["full_name"].as_str().unwrap_or("").trim().to_string();
            if full_name.is_empty() || !seen.insert(full_name.clone()) {
                continue;
            }
            let stars = item["stargazers_count"].as_u64().unwrap_or(0);
            let repo_name = full_name.split('/').nth(1).unwrap_or("").to_lowercase();
            let name_match = notable.iter().any(|token| {
                repo_name == *token
                    || repo_name.starts_with(&format!("{token}-"))
                    || repo_name.ends_with(&format!("-{token}"))
                    || repo_name.contains(token)
            });
            let score = (name_match as u64) * 1_000_000 + stars.min(1_000_000);
            repos.push(Repo {
                score,
                full_name,
                description: item["description"]
                    .as_str()
                    .unwrap_or("")
                    .trim()
                    .to_string(),
                html_url: item["html_url"].as_str().unwrap_or("").trim().to_string(),
            });
        }
    }
    if repos.is_empty() {
        return None;
    }
    repos.sort_by_key(|repo| std::cmp::Reverse(repo.score));
    repos.truncate(3);

    // Fetch releases for the two best repos in parallel.
    let release_urls: Vec<String> = repos
        .iter()
        .take(2)
        .map(|repo| {
            format!(
                "https://api.github.com/repos/{}/releases?per_page=10",
                repo.full_name
            )
        })
        .collect();
    let releases_future = join_all(
        release_urls
            .iter()
            .map(|url| github_json(client, cfg, url, Duration::from_secs(600))),
    );
    let release_values = tokio::time::timeout(Duration::from_secs(10), releases_future)
        .await
        .unwrap_or_default();

    let versions = github_version_tokens(query);
    let mut matching = Vec::new();
    let mut latest = Vec::new();
    for (repo, value) in repos.iter().take(2).zip(release_values) {
        let Some(items) = value.and_then(|value| value.as_array().cloned()) else {
            continue;
        };
        if items.is_empty() {
            continue;
        }
        if let Some(release) = items
            .iter()
            .find(|release| release_matches_version(release, &versions))
        {
            matching.push(format_github_release(&repo.full_name, release));
        } else if let Some(release) = items.first() {
            latest.push(format_github_release(&repo.full_name, release));
        }
    }
    let mut entries = if !matching.is_empty() {
        matching
    } else if !versions.is_empty() {
        // A specific version was requested but no release matched it; do not
        // substitute a different (latest) release as if it were the answer.
        return None;
    } else {
        latest
    };
    if entries.is_empty() && versions.is_empty() {
        for repo in repos.iter().take(3) {
            let description = repo
                .description
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            let mut line = format!("{} - {}", repo.full_name, repo.html_url);
            if !description.is_empty() {
                line.push_str("\n   ");
                line.push_str(&truncate(&description, 220));
            }
            entries.push(line);
        }
    }
    entries.truncate(3);
    let has_release = entries.iter().any(|entry| entry.contains("GitHub Release"));
    let mut numbered: Vec<String> = entries
        .into_iter()
        .enumerate()
        .map(|(index, entry)| format!("{}. {}", index + 1, entry))
        .collect();
    if has_release {
        numbered.push(
            "Примечание: полный текст GitHub Release уже передан выше — не вызывай fetch_page или open_url для этого URL."
                .to_string(),
        );
    }
    Some(numbered)
}

#[cfg(test)]
async fn web_search(client: &reqwest::Client, cfg: &Config, query: &str) -> Result<String> {
    web_search_with_context(client, cfg, query, "").await
}

async fn web_search_with_context(
    client: &reqwest::Client,
    cfg: &Config,
    query: &str,
    user_query: &str,
) -> Result<String> {
    if query.trim().is_empty() {
        anyhow::bail!("empty query");
    }

    let normalized = normalize_query(query);
    let query = normalized.as_str();
    let github_query = if user_query.trim().is_empty() {
        query.to_string()
    } else {
        format!("{} {}", query, user_query.trim())
    };

    let cache_key = if user_query.trim().is_empty() {
        query.to_string()
    } else {
        format!("{query} || {}", user_query.trim())
    };
    if let Ok(cache) = cache().lock() {
        if let Some((at, value)) = cache.get(&cache_key) {
            if at.elapsed() < Duration::from_secs(300) {
                return Ok(value.clone());
            }
        }
    }

    let search_mode = cfg.app_settings.services.search_mode.as_str();
    let cache_and_return = |result: String| -> Result<String> {
        if let Ok(mut cache) = cache().lock() {
            cache.insert(cache_key.clone(), (Instant::now(), result.clone()));
        }
        Ok(result)
    };

    let github_needed = looks_like_github_query(&github_query);
    let mut github_lines: Vec<String> = Vec::new();
    let mut github_attempted = false;

    // Wigolo runs on the user's machine, fans out to many engines in parallel
    // and needs no API key. For version/changelog/GitHub queries, run the
    // authoritative GitHub lookup alongside Wigolo with short per-backend
    // deadlines instead of waiting 8 s + 12 s sequentially.
    if matches!(search_mode, "auto" | "wigolo") {
        let mut found_wigolo: Vec<String> = Vec::new();
        if github_needed {
            github_attempted = true;
            let (github_result, wigolo_result) = tokio::join!(
                tokio::time::timeout(
                    Duration::from_secs(5),
                    github_search(client, cfg, &github_query),
                ),
                tokio::time::timeout(Duration::from_secs(7), wigolo_search(client, cfg, query))
            );
            match github_result {
                Ok(Some(found)) => {
                    let has_release = found.iter().any(|line| line.contains("GitHub Release"));
                    let strict_version = !github_version_tokens(&github_query).is_empty();
                    github_lines = found;
                    if has_release && (strict_version || github_explicit(&github_query)) {
                        return cache_and_return(github_lines.join("\n"));
                    }
                }
                Ok(None) => {}
                Err(_) => eprintln!("github: таймаут, продолжаю без GitHub"),
            }
            match wigolo_result {
                Ok(Ok(found)) => found_wigolo = found,
                Ok(Err(err)) => {
                    if cfg.debug {
                        eprintln!("wigolo: {err}");
                    }
                }
                Err(_) => eprintln!("wigolo: таймаут, переключаюсь на резервный поиск"),
            }
        } else {
            match tokio::time::timeout(Duration::from_secs(7), wigolo_search(client, cfg, query))
                .await
            {
                Ok(Ok(found)) => found_wigolo = found,
                Ok(Err(err)) => {
                    if cfg.debug {
                        eprintln!("wigolo: {err}");
                    }
                }
                Err(_) => eprintln!("wigolo: таймаут, переключаюсь на резервный поиск"),
            }
        }
        if !github_lines.is_empty() || !found_wigolo.is_empty() {
            let mut combined = github_lines.clone();
            combined.extend(found_wigolo);
            return cache_and_return(combined.join("\n"));
        }
    }

    if github_needed && !github_attempted && github_lines.is_empty() {
        if let Ok(Some(found)) = tokio::time::timeout(
            Duration::from_secs(6),
            github_search(client, cfg, &github_query),
        )
        .await
        {
            github_lines = found;
        }
    }

    // Paid providers only when explicitly requested or in auto fallback.
    // Tavily and Bright Data run concurrently so one slow/blocked provider
    // cannot add a full timeout before the next fallback.
    if search_mode != "duckduckgo" && search_mode != "wigolo" {
        let (tavily, brightdata) = if search_mode == "auto" {
            tokio::join!(
                tavily_search(client, cfg, query),
                brightdata_search(client, cfg, query)
            )
        } else {
            (tavily_search(client, cfg, query).await, None)
        };
        if let Some(found) = tavily
            && !found.is_empty()
        {
            return cache_and_return(found.join("\n"));
        }
        if let Some(found) = brightdata
            && !found.is_empty()
        {
            return cache_and_return(found.join("\n"));
        }
    }

    let limit = Duration::from_secs(4);
    let lower = query.to_lowercase();
    let newsy = lower.contains("новост") || lower.contains("news");
    let skip_wiki = [
        "патч",
        "patch",
        "мета",
        "meta",
        "тир",
        "tier",
        "билд",
        "build",
        "новост",
        "news",
        "курс",
        "цена",
        "price",
    ]
    .iter()
    .any(|word| lower.contains(word));

    let mut lines = github_lines;

    // News queries go to Google News first, everything else races the two
    // general engines and takes whichever returns useful results first.
    if newsy {
        if let Ok(Ok(found)) =
            tokio::time::timeout(Duration::from_secs(2), gnews_search(client, query)).await
        {
            lines.extend(found);
        }
    }

    if lines.is_empty() {
        if let Ok(Some(found)) = tokio::time::timeout(
            limit,
            first_results(ddg_search(client, query), bing_search(client, query)),
        )
        .await
        {
            lines.extend(filter_or_keep(query, found));
        }
    }

    if lines.is_empty() && !newsy {
        if let Ok(Ok(found)) =
            tokio::time::timeout(Duration::from_secs(2), gnews_search(client, query)).await
        {
            lines.extend(found);
        }
    }

    // Wikipedia only for encyclopedic questions: for game patches it happily
    // returns things like "Корсаков (город)", so keep the strict relevance
    // filter here instead of falling back to unrelated articles.
    if lines.is_empty() && !skip_wiki && !newsy {
        if let Ok(Ok(found)) =
            tokio::time::timeout(Duration::from_secs(2), wikipedia_search(client, query)).await
        {
            lines.extend(filter_relevant(query, &found));
        }
    }

    lines.truncate(8);

    if lines.is_empty() {
        return Ok("Поиск не дал релевантных результатов.".to_string());
    }

    cache_and_return(lines.join("\n"))
}

/// Run two search requests concurrently and return the first non-empty result.
async fn first_results<F1, F2>(first: F1, second: F2) -> Option<Vec<String>>
where
    F1: std::future::Future<Output = Result<Vec<String>>>,
    F2: std::future::Future<Output = Result<Vec<String>>>,
{
    tokio::pin!(first);
    tokio::pin!(second);
    let mut first_done = false;
    let mut second_done = false;
    loop {
        tokio::select! {
            result = &mut first, if !first_done => {
                first_done = true;
                if let Ok(lines) = result
                    && !lines.is_empty()
                {
                    return Some(lines);
                }
                if second_done {
                    return None;
                }
            }
            result = &mut second, if !second_done => {
                second_done = true;
                if let Ok(lines) = result
                    && !lines.is_empty()
                {
                    return Some(lines);
                }
                if first_done {
                    return None;
                }
            }
        }
    }
}

/// Relevance filtering should remove noise, never discard every valid result
/// just because the wording differs from the query.
fn filter_or_keep(query: &str, lines: Vec<String>) -> Vec<String> {
    let filtered = filter_relevant(query, &lines);
    if filtered.is_empty() { lines } else { filtered }
}

/// Keep only results that share a meaningful word with the query.
fn filter_relevant(query: &str, lines: &[String]) -> Vec<String> {
    // Version queries ("7.42a", "2026.11") legitimately return pages in other
    // languages; substring matching would drop them.
    if has_version(query) {
        return lines.to_vec();
    }

    let roots = keyword_roots(query);
    if roots.is_empty() {
        return lines.to_vec();
    }

    lines
        .iter()
        .filter(|line| {
            let lowered = line.to_lowercase();
            roots.iter().any(|root| lowered.contains(root))
        })
        .cloned()
        .collect()
}

fn keyword_roots(query: &str) -> Vec<String> {
    const STOP: &[&str] = &[
        "как",
        "что",
        "кто",
        "где",
        "когда",
        "почему",
        "зачем",
        "сейчас",
        "это",
        "для",
        "the",
        "and",
        "what",
        "who",
        "how",
        "why",
        "when",
        "where",
        "current",
        "now",
        "does",
    ];

    query
        .split(|c: char| !c.is_alphanumeric())
        .map(|word| word.to_lowercase())
        .filter(|word| word.chars().count() >= 3 && !STOP.contains(&word.as_str()))
        .map(|word| stem(&word))
        .collect()
}

/// Crude stemmer for Russian endings ("доты"/"дота" -> "дот"). It only needs
/// to be good enough for a substring relevance check.
fn stem(word: &str) -> String {
    let mut chars: Vec<char> = word.chars().collect();
    let vowels = "аеиоуыэюяйь";

    if chars.len() > 4 && chars.last().is_some_and(|c| vowels.contains(*c)) {
        chars.pop();
        if chars.len() > 4 && chars.last().is_some_and(|c| vowels.contains(*c)) {
            chars.pop();
        }
    }

    chars.into_iter().collect()
}

async fn wikipedia_search(client: &reqwest::Client, query: &str) -> Result<Vec<String>> {
    let url = format!(
        "https://ru.wikipedia.org/w/api.php?action=query&list=search&srsearch={}&format=json&utf8=1&srlimit=3",
        urlencoding::encode(query)
    );
    let value: Value = client
        .get(url)
        .header(reqwest::header::USER_AGENT, WIKI_UA)
        .send()
        .await?
        .json()
        .await?;

    let mut out = Vec::new();
    if let Some(items) = value["query"]["search"].as_array() {
        for item in items.iter().take(3) {
            let title = item["title"].as_str().unwrap_or("");
            let snippet = strip_tags(item["snippet"].as_str().unwrap_or(""));
            if title.is_empty() {
                continue;
            }

            let summary = match wikipedia_summary(client, title).await {
                Ok(text) if !text.is_empty() => text,
                _ => snippet.clone(),
            };

            out.push(format!(
                "{}. {} — https://ru.wikipedia.org/wiki/{}\n   {}",
                out.len() + 1,
                title,
                urlencoding::encode(title),
                truncate(&summary, 400)
            ));
        }
    }
    Ok(out)
}

async fn wikipedia_summary(client: &reqwest::Client, title: &str) -> Result<String> {
    let url = format!(
        "https://ru.wikipedia.org/api/rest_v1/page/summary/{}",
        urlencoding::encode(title)
    );
    let value: Value = client
        .get(url)
        .header(reqwest::header::USER_AGENT, WIKI_UA)
        .send()
        .await?
        .json()
        .await?;
    Ok(value["extract"].as_str().unwrap_or("").to_string())
}

async fn gnews_search(client: &reqwest::Client, query: &str) -> Result<Vec<String>> {
    let url = format!(
        "https://news.google.com/rss/search?q={}&hl=ru&gl=RU&ceid=RU:ru",
        urlencoding::encode(query)
    );
    let xml = client
        .get(url)
        .header(reqwest::header::USER_AGENT, USER_AGENT)
        .send()
        .await?
        .text()
        .await?;

    let mut out = Vec::new();
    for cap in rss_item_regex().captures_iter(&xml).take(5) {
        let title = strip_cdata(&cap[1]);
        let link = cap[2].trim();
        if title.is_empty() {
            continue;
        }
        out.push(format!("{}. {} — {}", out.len() + 1, title, link));
    }
    Ok(out)
}

async fn ddg_search(client: &reqwest::Client, query: &str) -> Result<Vec<String>> {
    let url = format!(
        "https://html.duckduckgo.com/html/?q={}",
        urlencoding::encode(query)
    );
    let response = client
        .get(url)
        .header(reqwest::header::USER_AGENT, USER_AGENT)
        .header(
            reqwest::header::ACCEPT,
            "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
        )
        .header(reqwest::header::ACCEPT_LANGUAGE, "ru-RU,ru;q=0.9,en;q=0.8")
        .header(reqwest::header::REFERER, "https://duckduckgo.com/")
        .send()
        .await?;

    if !response.status().is_success() {
        anyhow::bail!("ddg HTTP {}", response.status());
    }
    let html = response.text().await?;

    let links: Vec<_> = ddg_link_regex().captures_iter(&html).collect();
    let snippets: Vec<_> = ddg_snippet_regex().captures_iter(&html).collect();
    let mut out = Vec::new();

    for (i, cap) in links.iter().take(5).enumerate() {
        let link = clean_ddg_url(&cap[1]);
        let title = strip_tags(&cap[2]);
        if title.is_empty() || link.is_empty() {
            continue;
        }
        let snippet = snippets
            .get(i)
            .map(|c| strip_tags(&c[1]))
            .unwrap_or_default();

        let mut line = format!("{}. {} — {}", out.len() + 1, title, link);
        if !snippet.is_empty() {
            line.push_str(&format!("\n   {}", truncate(&snippet, 220)));
        }
        out.push(line);
    }

    Ok(out)
}

async fn bing_search(client: &reqwest::Client, query: &str) -> Result<Vec<String>> {
    let url = format!(
        "https://www.bing.com/search?q={}&setlang=ru&cc=ru",
        urlencoding::encode(query)
    );
    let response = client
        .get(url)
        .header(reqwest::header::USER_AGENT, USER_AGENT)
        .header(reqwest::header::ACCEPT_LANGUAGE, "ru-RU,ru;q=0.9,en;q=0.8")
        .send()
        .await?;

    if !response.status().is_success() {
        anyhow::bail!("bing HTTP {}", response.status());
    }
    let html = response.text().await?;
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();

    for chunk in html.split("<li class=\"b_algo\"").skip(1).take(6) {
        let Some(cap) = h2_regex().captures(chunk) else {
            continue;
        };
        let link = clean_bing_url(&cap[1]);
        let title = strip_tags(&cap[2]);
        if title.is_empty() || !seen.insert(link.clone()) {
            continue;
        }
        let snippet = p_regex()
            .captures(chunk)
            .map(|c| strip_tags(&c[1]))
            .unwrap_or_default();

        let mut line = format!("{}. {} — {}", out.len() + 1, title, link);
        if !snippet.is_empty() {
            line.push_str(&format!("\n   {}", truncate(&snippet, 220)));
        }
        out.push(line);
        if out.len() >= 5 {
            break;
        }
    }

    Ok(out)
}

fn configured_apps(cfg: &Config) -> Result<Vec<pc_control::AppEntry>> {
    let raw = match std::fs::read_to_string(&cfg.apps_file) {
        Ok(raw) => raw,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(err.into()),
    };
    let raw = raw.trim_start_matches('\u{feff}').trim();
    let mut entries: Vec<pc_control::AppEntry> = Vec::new();
    if !raw.is_empty() {
        let apps: HashMap<String, String> = serde_json::from_str(raw)?;
        entries.extend(apps.into_iter().map(|(name, target)| pc_control::AppEntry {
            name,
            target,
            source: pc_control::AppSource::Configured,
        }));
    }
    entries.extend(
        pc_control::pc_map()
            .apps
            .iter()
            .map(|(name, target)| pc_control::AppEntry {
                name: name.clone(),
                target: target.clone(),
                source: pc_control::AppSource::PcMap,
            }),
    );
    entries.sort_by_key(|entry| entry.name.clone());
    Ok(entries)
}

async fn open_app(cfg: &Config, name: &str, monitor: Option<u32>) -> Result<String> {
    let configured = configured_apps(cfg)?;
    let launched = pc_control::open_app(name, configured).await?;
    let Some(monitor) = monitor else {
        return Ok(launched);
    };
    if name.trim().is_empty()
        || matches!(
            name.trim().to_lowercase().as_str(),
            "list" | "список" | "все приложения"
        )
    {
        return Ok(launched);
    }
    let Some(query) = wait_for_app_window(name, Duration::from_millis(2000)).await else {
        return Ok(format!(
            "{launched} Окно приложения «{}» не появилось за 2 с — перенести на монитор {monitor} не удалось.",
            name.trim()
        ));
    };
    let outcome = pc_control::move_window_to_monitor(&query, monitor, "full", false).await?;
    Ok(format!(
        "{launched} {}",
        format_window_outcome("move_to_monitor", &query, outcome)
    ))
}

/// Wait until the just-launched app window becomes active (or appears in the
/// window list) and return a query that resolves back to it.
async fn wait_for_app_window(name: &str, timeout: Duration) -> Option<String> {
    let started = Instant::now();
    loop {
        if let Ok(active) = pc_control::active_window().await
            && pc_control::window_matches(name, &active)
        {
            return Some(active.title);
        }
        if started.elapsed() >= timeout {
            break;
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
    let windows = pc_control::list_windows().await.ok()?;
    windows
        .into_iter()
        .find(|window| pc_control::window_matches(name, window))
        .map(|window| window.title)
}

fn window_line(window: &pc_control::WindowInfo) -> String {
    let rect = window
        .bounds
        .map(|(left, top, right, bottom)| format!(", rect=({left},{top})-({right},{bottom})"))
        .unwrap_or_default();
    format!(
        "{} ({}, monitor {}{rect})",
        truncate(&window.title, 120),
        if window.process.trim().is_empty() {
            "?"
        } else {
            &window.process
        },
        if window.monitor == 0 {
            "?".to_string()
        } else {
            window.monitor.to_string()
        }
    )
}

fn format_window_list(windows: &[pc_control::WindowInfo]) -> String {
    if windows.is_empty() {
        return "Окон с заголовками не найдено.".to_string();
    }
    let mut lines: Vec<String> = windows.iter().take(30).map(window_line).collect();
    if windows.len() > 30 {
        lines.push(format!("… ещё {}", windows.len() - 30));
    }
    format!("Окна:\n{}", lines.join("\n"))
}

fn format_monitors(monitors: &[pc_control::MonitorInfo]) -> String {
    if monitors.is_empty() {
        return "Мониторы не найдены.".to_string();
    }
    let lines = monitors
        .iter()
        .map(|monitor| {
            format!(
                "#{}{} {}x{} (work {}x{}, origin {},{})",
                monitor.index,
                if monitor.primary { " primary" } else { "" },
                monitor.width(),
                monitor.height(),
                monitor.work_width(),
                monitor.work_height(),
                monitor.left,
                monitor.top
            )
        })
        .collect::<Vec<_>>();
    format!("Мониторы:\n{}", lines.join("\n"))
}

fn window_action_label(action: &str) -> &'static str {
    match action {
        "focus" => "Фокус на",
        "minimize" => "Свернул",
        "maximize" => "Развернул",
        "restore" => "Восстановил",
        "close" => "Закрываю",
        "move_to_monitor" => "Перенёс",
        "tile" | "snap" => "Разложил",
        _ => "Готово:",
    }
}

fn windows_word(n: usize) -> &'static str {
    if n % 100 == 11 {
        return "окон";
    }
    match n % 10 {
        1 => "окно",
        2..=4 => "окна",
        _ => "окон",
    }
}

fn format_window_outcome(
    action: &str,
    query: &str,
    outcome: pc_control::WindowActionOutcome,
) -> String {
    match outcome {
        pc_control::WindowActionOutcome::Done(window) => {
            format!("{} {}.", window_action_label(action), window_line(&window))
        }
        pc_control::WindowActionOutcome::DoneMany(windows) => {
            let list = windows
                .iter()
                .take(8)
                .map(|window| truncate(&window.title, 80))
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                "{} {} {}: {list}.",
                window_action_label(action),
                windows.len(),
                windows_word(windows.len())
            )
        }
        pc_control::WindowActionOutcome::Ambiguous(windows) => {
            let list = windows
                .iter()
                .take(8)
                .map(|window| window.title.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            format!("Уточни окно (несколько совпадений): {list}")
        }
        pc_control::WindowActionOutcome::NotFound => {
            format!("Окно по запросу «{query}» не найдено.")
        }
    }
}

async fn window_control(
    action: &str,
    query: &str,
    monitor: Option<u32>,
    layout: &str,
    maximize: bool,
) -> Result<String> {
    match action {
        "active" => {
            let window = pc_control::active_window().await?;
            Ok(format!("Активное окно: {}", window_line(&window)))
        }
        "list" => Ok(format_window_list(&pc_control::list_windows().await?)),
        "list_monitors" => Ok(format_monitors(&pc_control::list_monitors().await?)),
        "minimize_all" => {
            let windows = pc_control::minimize_all_windows().await?;
            if windows.is_empty() {
                Ok("Нечего сворачивать: видимых окон не найдено.".to_string())
            } else {
                let list = windows
                    .iter()
                    .take(8)
                    .map(|window| truncate(&window.title, 80))
                    .collect::<Vec<_>>()
                    .join(", ");
                Ok(format!(
                    "Свернул {} {}: {list}.",
                    windows.len(),
                    windows_word(windows.len())
                ))
            }
        }
        "move_to_monitor" => {
            let monitor = monitor.ok_or_else(|| anyhow::anyhow!("нужен monitor: 1..N"))?;
            let mut outcome =
                pc_control::move_window_to_monitor(query, monitor, layout, maximize).await?;
            for _ in 0..10 {
                if !matches!(outcome, pc_control::WindowActionOutcome::NotFound) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(120)).await;
                outcome =
                    pc_control::move_window_to_monitor(query, monitor, layout, maximize).await?;
            }
            Ok(format_window_outcome(action, query, outcome))
        }
        "tile" | "snap" => {
            let mut outcome = pc_control::tile_window(query, layout, monitor).await?;
            for _ in 0..10 {
                if !matches!(outcome, pc_control::WindowActionOutcome::NotFound) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(120)).await;
                outcome = pc_control::tile_window(query, layout, monitor).await?;
            }
            Ok(format_window_outcome(action, query, outcome))
        }
        "focus" => {
            let mut outcome = pc_control::window_action(action, query).await?;
            for _ in 0..10 {
                if !matches!(outcome, pc_control::WindowActionOutcome::NotFound) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(120)).await;
                outcome = pc_control::window_action(action, query).await?;
            }
            Ok(format_window_outcome(action, query, outcome))
        }
        "minimize" | "maximize" | "restore" | "close" => {
            let outcome = pc_control::window_action(action, query).await?;
            Ok(format_window_outcome(action, query, outcome))
        }
        other => anyhow::bail!("неизвестное действие window_control: {other}"),
    }
}

async fn clipboard(action: &str, text: &str) -> Result<String> {
    match action {
        "read" => {
            let text = pc_control::read_clipboard().await?;
            Ok(format!("Буфер обмена:\n{}", truncate(&text, 2_000)))
        }
        "write" => {
            pc_control::write_clipboard(text).await?;
            Ok("Записал текст в буфер обмена.".to_string())
        }
        other => anyhow::bail!("неизвестное действие clipboard: {other}"),
    }
}

fn gb(bytes: u64) -> f64 {
    bytes as f64 / 1_073_741_824.0
}

fn format_system_info(info: &pc_control::SystemSnapshot, focus: &str) -> String {
    let mut lines = Vec::new();
    let include_processes = focus != "disks";
    let include_disks = focus != "processes";

    if include_processes {
        lines.push(format!(
            "CPU: {:.1}% ({} ядер)",
            info.cpu_percent, info.cores
        ));
        lines.push(format!(
            "RAM: {:.2} / {:.2} ГБ",
            gb(info.ram_used_bytes),
            gb(info.ram_total_bytes)
        ));
    }
    if include_disks {
        if info.disks.is_empty() {
            lines.push("Диски: нет данных".to_string());
        } else {
            lines.push("Диски:".to_string());
            for disk in info.disks.iter().take(10) {
                lines.push(format!(
                    "  {} {:.1} / {:.1} ГБ свободно",
                    disk.mount_point,
                    gb(disk.free_bytes),
                    gb(disk.total_bytes)
                ));
            }
        }
    }
    if include_processes {
        lines.push("Топ по памяти:".to_string());
        for process in &info.top_memory {
            lines.push(format!(
                "  {} — {:.0} МБ",
                truncate(&process.name, 60),
                process.memory_bytes as f64 / 1_048_576.0
            ));
        }
        lines.push("Топ по CPU:".to_string());
        for process in &info.top_cpu {
            lines.push(format!(
                "  {} — {:.1}%",
                truncate(&process.name, 60),
                process.cpu_percent
            ));
        }
    }
    lines.join("\n")
}

async fn system_info_tool(focus: &str) -> Result<String> {
    let info = pc_control::system_info(focus).await?;
    Ok(format_system_info(&info, focus))
}

fn matches_filter(filter: &str, text: &str) -> bool {
    let filter = filter.trim().to_lowercase();
    filter.is_empty() || text.to_lowercase().contains(&filter)
}

async fn pc_map_tool(cfg: &Config, scope: &str, filter: &str, action: &str) -> Result<String> {
    if action.eq_ignore_ascii_case("rescan") {
        let path = tokio::task::spawn_blocking(pc_control::rescan_pc_map)
            .await
            .map_err(|err| anyhow::anyhow!("pc_map rescan task: {err}"))??;
        return Ok(format!(
            "Обновил {} — папки, приложения, мониторы и плейлисты пересобраны.",
            path.display()
        ));
    }
    let map = pc_control::pc_map();
    match scope {
        "overview" => Ok(pc_control::environment_passport().to_string()),
        "windows" => {
            let windows = pc_control::list_windows().await?;
            let filtered: Vec<_> = windows
                .into_iter()
                .filter(|window| {
                    matches_filter(filter, &window.title) || matches_filter(filter, &window.process)
                })
                .take(40)
                .collect();
            Ok(format_window_list(&filtered))
        }
        "monitors" => Ok(format_monitors(&pc_control::list_monitors().await?)),
        "apps" => {
            let configured = configured_apps(cfg)?;
            let apps = tokio::task::spawn_blocking(move || pc_control::discover_apps(configured))
                .await
                .map_err(|err| anyhow::anyhow!("app discovery task: {err}"))?;
            let mut names: Vec<String> = apps
                .into_iter()
                .filter(|app| matches_filter(filter, &app.name))
                .map(|app| app.name)
                .collect();
            names.sort_by_key(|name| name.to_lowercase());
            names.dedup();
            names.truncate(80);
            if names.is_empty() {
                Ok("Приложения не найдены.".to_string())
            } else {
                Ok(format!(
                    "Приложения ({}): {}",
                    names.len(),
                    names.join(", ")
                ))
            }
        }
        "folders" => {
            let mut lines: Vec<String> = map
                .folders
                .iter()
                .filter(|(name, path)| matches_filter(filter, name) || matches_filter(filter, path))
                .map(|(name, path)| format!("{name} -> {path}"))
                .collect();
            lines.sort();
            if lines.is_empty() {
                Ok("Папки PC map не заданы.".to_string())
            } else {
                Ok(format!("Папки:\n{}", lines.join("\n")))
            }
        }
        "macros" => {
            let mut lines: Vec<String> = map
                .macros
                .iter()
                .filter(|mac| {
                    matches_filter(filter, &mac.name) || matches_filter(filter, &mac.command)
                })
                .map(|mac| {
                    if mac.description.trim().is_empty() {
                        format!("{}: {}", mac.name, mac.command)
                    } else {
                        format!("{} — {}: {}", mac.name, mac.description, mac.command)
                    }
                })
                .collect();
            lines.sort();
            if lines.is_empty() {
                Ok("Макросы PC map не заданы.".to_string())
            } else {
                Ok(format!("Макросы:\n{}", lines.join("\n")))
            }
        }
        other => anyhow::bail!("неизвестный scope pc_map: {other}"),
    }
}

/// Deterministic fallback for a local playlist. The LLM sometimes calls
/// `play_music` with a track that only exists in the user's local playlist;
/// Spotify streaming then returns a completely different artist. Playlists and
/// aliases come from `aliases.json`; an empty config disables this routing.
fn local_playlist_track(query: &str) -> Option<(String, String)> {
    local_playlist_track_with(&aliases::load().local_playlists, query)
}

fn playlist_hints_from_context(text: &str) -> Vec<String> {
    static PLAYLIST_LINE: OnceLock<Regex> = OnceLock::new();
    let regex = PLAYLIST_LINE.get_or_init(|| {
        Regex::new(r"(?i)(?:плейлист[а-яё]*|playlists?)\s*[:—=\-]\s*(.+)").unwrap()
    });
    let mut out = Vec::new();
    for captures in regex.captures_iter(text) {
        let rest = captures[1].trim();
        for item in rest.split([',', ';']) {
            let name = item
                .trim()
                .trim_matches(|ch: char| {
                    ch.is_whitespace() || matches!(ch, '"' | '\'' | '«' | '»' | '“' | '”')
                })
                .trim();
            if (2..=80).contains(&name.chars().count()) {
                out.push(name.to_string());
            }
        }
    }
    out
}

fn playlist_pairs() -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut seen = HashSet::new();
    let mut push = |hint: &str, canonical: &str| {
        let hint = hint.trim();
        let canonical = canonical.trim();
        if hint.is_empty() || canonical.is_empty() {
            return;
        }
        let key = pc_control::phonetic_key(hint);
        let key = if key.is_empty() {
            hint.to_lowercase()
        } else {
            key
        };
        if seen.insert(key) {
            out.push((hint.to_string(), canonical.to_string()));
        }
    };
    for playlist in &pc_control::pc_map().playlists {
        push(playlist, playlist);
    }
    for playlist in &aliases::load().local_playlists {
        push(&playlist.playlist, &playlist.playlist);
        for alias in &playlist.aliases {
            push(alias, &playlist.playlist);
        }
    }
    let context_path = crate::config::resolve_runtime_path("user_context.txt");
    if let Ok(context) = std::fs::read_to_string(context_path) {
        for playlist in playlist_hints_from_context(&context) {
            push(&playlist, &playlist);
        }
    }
    out
}

/// Whether the user message names one of the configured local playlists.
pub fn mentions_known_playlist(text: &str) -> bool {
    let lower = text.to_lowercase().replace('ё', "е");
    playlist_pairs().iter().any(|(hint, _)| {
        let hint = hint.trim().to_lowercase().replace('ё', "е");
        hint.chars().count() >= 3 && lower.contains(&hint)
    })
}

fn known_playlists() -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for (_, canonical) in playlist_pairs() {
        let key = pc_control::phonetic_key(&canonical);
        let fallback = canonical.to_lowercase();
        if seen.insert(if key.is_empty() { fallback } else { key }) {
            out.push(canonical);
        }
    }
    out
}

fn playlist_hints_suffix() -> String {
    let hints = known_playlists();
    if hints.is_empty() {
        String::new()
    } else {
        format!(
            " Известные плейлисты: {}.",
            hints
                .iter()
                .take(12)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        )
    }
}

#[cfg(test)]
fn resolve_playlist_name_from(query: &str, known: &[String]) -> Option<String> {
    let query = query.trim();
    if let Some(exact) = known.iter().find(|name| {
        pc_control::normalize_for_match(name) == pc_control::normalize_for_match(query)
    }) {
        return Some(exact.clone());
    }
    known
        .iter()
        .filter_map(|name| pc_control::fuzzy_name_score(query, name).map(|score| (score, name)))
        .min_by_key(|(score, _)| *score)
        .filter(|(score, _)| *score <= 130)
        .map(|(_, name)| name.clone())
}

fn resolve_playlist_name(query: &str) -> String {
    let query = query.trim();
    let pairs = playlist_pairs();
    if let Some(exact) = pairs.iter().find(|(hint, _)| {
        pc_control::normalize_for_match(hint) == pc_control::normalize_for_match(query)
    }) {
        return exact.1.clone();
    }
    pairs
        .iter()
        .filter_map(|(hint, canonical)| {
            pc_control::fuzzy_name_score(query, hint).map(|score| (score, canonical))
        })
        .min_by_key(|(score, _)| *score)
        .filter(|(score, _)| *score <= 130)
        .map(|(_, canonical)| canonical.clone())
        .unwrap_or_else(|| query.to_string())
}

fn local_playlist_track_with(
    playlists: &[aliases::LocalPlaylist],
    query: &str,
) -> Option<(String, String)> {
    let lower = query.to_lowercase().replace('ё', "е");
    if ["альбом", "album", "плейлист", "playlist"]
        .iter()
        .any(|word| lower.contains(word))
    {
        return None;
    }

    for playlist in playlists {
        let mut names: Vec<&str> = playlist.aliases.iter().map(String::as_str).collect();
        names.push(playlist.playlist.as_str());
        let matches_playlist = names.iter().any(|alias| {
            let alias = alias.to_lowercase().replace('ё', "е");
            !alias.is_empty() && lower.contains(&alias)
        });
        if !matches_playlist {
            continue;
        }

        let mut track = query.to_string();
        for alias in &names {
            if alias.trim().is_empty() {
                continue;
            }
            if let Ok(regex) = Regex::new(&format!("(?i){}", regex::escape(alias))) {
                track = regex.replace_all(&track, " ").to_string();
            }
        }
        for word in [
            "включи",
            "включай",
            "включить",
            "поставь",
            "поставить",
            "песню",
            "песни",
            "песня",
            "трек",
            "трека",
            "мне",
            "меня",
            "пожалуйста",
            "please",
            "play",
            "song",
            "track",
        ] {
            if let Ok(regex) = Regex::new(&format!("(?i){}", regex::escape(word))) {
                track = regex.replace_all(&track, " ").to_string();
            }
        }

        let track = Regex::new(r"(?i)^\s*(?:и|and)\s+")
            .map(|regex| regex.replace(&track, "").to_string())
            .unwrap_or(track);
        let track = track
            .trim_matches(|ch: char| {
                ch.is_whitespace()
                    || matches!(
                        ch,
                        ',' | ';' | '-' | '—' | '–' | '|' | '/' | '.' | '!' | '?' | '«' | '»' | '"'
                    )
            })
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");

        if track.chars().filter(|ch| ch.is_alphanumeric()).count() >= 2 {
            return Some((playlist.playlist.clone(), track));
        }
    }
    None
}

async fn play_music(query: &str, artist: &str, album: bool, user_query: &str) -> Result<String> {
    let query = query.trim();
    let artist = artist.trim();
    if query.is_empty() && artist.is_empty() {
        anyhow::bail!("empty query");
    }

    if !album && !query.is_empty() {
        if let Some((playlist, track)) = local_playlist_track(query) {
            match play_playlist_track(&playlist, &track).await {
                Ok(result) => return Ok(result),
                Err(err) => anyhow::bail!(
                    "В плейлисте {playlist} не нашёл «{track}»: {}",
                    truncate(&err.to_string(), 160)
                ),
            }
        }
    }

    // Prefer the bundled Spotify MCP server: universal track -> artist/album
    // -> playlist resolution, market-localized search, popularity ranking and
    // user library priority. It also parses the original user phrase for
    // artist hints.
    if let Some(result) = crate::mcp::call(
        "mcp__spotify__play",
        &json!({
            "query": if query.is_empty() { artist } else { query },
            "artist": artist,
            "album": album,
            "user_query": user_query,
        }),
    )
    .await
    {
        match result {
            Ok(text) => return Ok(text),
            Err(err) => {
                let message = err.to_string();
                let retryable = message.contains("403")
                    || message.contains("401")
                    || message.contains("таймаут")
                    || message.contains("timeout");
                if !retryable {
                    return Err(err);
                }
                eprintln!("MCP spotify play failed ({message}); falling back to Spotify CLI");
            }
        }
    }

    // Fallback when the MCP server is not configured.
    let fallback_query =
        if artist.is_empty() || query.to_lowercase().contains(&artist.to_lowercase()) {
            query.to_string()
        } else if query.is_empty() {
            artist.to_string()
        } else {
            format!("{query} {artist}")
        };
    let mut command = sp_command();
    command.args(["play", fallback_query.as_str()]);
    if album {
        command.arg("--album");
    }
    let output = command.output().await.context("failed to run sp.cmd")?;

    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();

    if !output.status.success() {
        anyhow::bail!(
            "Spotify CLI: {}",
            truncate(format!("{stdout} {stderr}").trim(), 200)
        );
    }

    if stdout.is_empty() {
        Ok(format!("Запущено в Spotify по запросу: {fallback_query}"))
    } else {
        Ok(format!("Фактически включено: {}", truncate(&stdout, 180)))
    }
}

async fn play_playlist(query: &str, user_query: &str) -> Result<String> {
    let query = query.trim();
    if query.is_empty() {
        anyhow::bail!("empty playlist query");
    }
    let lower_query = query.to_lowercase().replace('ё', "е");
    let lower_user = user_query.to_lowercase().replace('ё', "е");
    let explicit_playlist = lower_query.contains("плейлист")
        || lower_query.contains("playlist")
        || lower_user.contains("плейлист")
        || lower_user.contains("playlist")
        || mentions_known_playlist(query)
        || mentions_known_playlist(user_query);

    if !explicit_playlist {
        // "Включи <X>" routed here by the model: run the same universal
        // resolver as play_music (track -> artist/album -> playlist).
        if let Some(result) = crate::mcp::call(
            "mcp__spotify__play",
            &json!({ "query": query, "user_query": user_query }),
        )
        .await
        {
            return result;
        }
    }

    let resolved = resolve_playlist_name(query);
    let mut mcp_error: Option<anyhow::Error> = None;
    if let Some(result) = crate::mcp::call(
        "mcp__spotify__playlist",
        &json!({ "name": resolved, "user_query": user_query }),
    )
    .await
    {
        match result {
            Ok(text) => return Ok(text),
            Err(err) => {
                eprintln!("MCP spotify playlist: {err}");
                mcp_error = Some(err);
            }
        }
    }
    match run_sp(&["playlist", &resolved]).await {
        Ok(result) => Ok(result),
        Err(err) => {
            if let Some(mcp_error) = mcp_error {
                anyhow::bail!("{mcp_error} (резервный Spotify CLI: {err})")
            } else {
                anyhow::bail!("{err}{}", playlist_hints_suffix())
            }
        }
    }
}

async fn play_playlist_track(playlist: &str, track: &str) -> Result<String> {
    let playlist = playlist.trim();
    let track = track.trim();
    if playlist.is_empty() || track.is_empty() {
        anyhow::bail!("нужны название плейлиста и трека");
    }
    let resolved = resolve_playlist_name(playlist);
    let mut mcp_error: Option<anyhow::Error> = None;
    if let Some(result) = crate::mcp::call(
        "mcp__spotify__playlist",
        &json!({
            "name": resolved,
            "track": track,
            "user_query": format!("трек {track} из плейлиста {resolved}"),
        }),
    )
    .await
    {
        match result {
            Ok(text) => return Ok(text),
            Err(err) => {
                eprintln!("MCP spotify playlist-track: {err}");
                mcp_error = Some(err);
            }
        }
    }
    match run_sp(&["playlist-track", track, "--playlist", &resolved]).await {
        Ok(result) => Ok(result),
        Err(err) => {
            if let Some(mcp_error) = mcp_error {
                anyhow::bail!("{mcp_error} (резервный Spotify CLI: {err})")
            } else {
                anyhow::bail!("{err}{}", playlist_hints_suffix())
            }
        }
    }
}

fn split_artist_names(raw: &str) -> Vec<String> {
    let mut names = Vec::new();
    for part in raw.split(|ch| matches!(ch, ',' | ';' | '+' | '&')) {
        let mut current: Vec<&str> = Vec::new();
        for word in part.split_whitespace() {
            let lower = word.to_lowercase();
            if lower == "и" || lower == "and" {
                if !current.is_empty() {
                    names.push(current.join(" "));
                    current.clear();
                }
            } else {
                current.push(word);
            }
        }
        if !current.is_empty() {
            names.push(current.join(" "));
        }
    }
    names
        .into_iter()
        .map(|name| {
            name.trim_matches(|ch| matches!(ch, '"' | '\'' | '«' | '»'))
                .trim()
                .to_string()
        })
        .filter(|name| !name.is_empty())
        .collect()
}

fn play_set_artists(args: &Value) -> Vec<String> {
    let mut names = Vec::new();
    if let Some(items) = args["artists"].as_array() {
        for item in items {
            if let Some(raw) = item.as_str() {
                names.extend(split_artist_names(raw));
            }
        }
    }
    if names.is_empty()
        && let Some(raw) = args["artist"].as_str()
    {
        names.extend(split_artist_names(raw));
    }
    let mut seen = HashSet::new();
    names.retain(|name| seen.insert(name.to_lowercase()));
    names
}

async fn play_set(args: &Value) -> Result<String> {
    let brief = args["brief"].as_str().unwrap_or("").trim();
    let artist = args["artist"].as_str().unwrap_or("").trim();
    let artists = play_set_artists(args);
    if brief.is_empty() && artist.is_empty() && artists.is_empty() {
        anyhow::bail!(
            "{}",
            crate::config::tr(
                "нужен brief, artist или artists",
                "brief, artist, or artists is required"
            )
        );
    }

    // Explicit artists are authoritative: ignore LLM candidate tracks so a
    // hallucinated "Artist - Title" can never add an unrelated song.
    let explicit_artist = !artists.is_empty();
    let spec = json!({
        "brief": brief,
        "mode": if explicit_artist { "artist" } else { args["mode"].as_str().unwrap_or("auto") },
        "artist": if explicit_artist { artists.join(", ") } else { artist.to_string() },
        "artists": artists,
        "candidates": if explicit_artist { json!([]) } else { args["candidates"].clone() },
        "count": args["count"].as_i64().unwrap_or(12).clamp(3, 50),
        "shuffle": args["shuffle"].as_bool().unwrap_or(true),
        "queue_only": args["queue_only"].as_bool().unwrap_or(false),
        "era": args["era"].as_str().unwrap_or("any"),
        "year_max": args["year_max"].as_i64(),
    });
    let stdout = run_sp_stdin(&["build-set"], &spec.to_string()).await?;
    let value: Value = serde_json::from_str(stdout.trim()).with_context(|| {
        format!(
            "sp build-set вернул не JSON: {}",
            truncate(stdout.trim(), 200)
        )
    })?;
    if !value["ok"].as_bool().unwrap_or(false) {
        anyhow::bail!(
            "{}",
            value["error"].as_str().unwrap_or_else(|| {
                if crate::config::language_is_russian() {
                    "не удалось собрать подборку"
                } else {
                    "could not build the set"
                }
            })
        );
    }

    let count = value["count"].as_i64().unwrap_or(0);
    let preview = value["tracks"]
        .as_array()
        .map(|tracks| {
            tracks
                .iter()
                .take(3)
                .filter_map(|track| {
                    Some(format!(
                        "{} — {}",
                        track["artists"].as_str()?,
                        track["name"].as_str()?
                    ))
                })
                .collect::<Vec<_>>()
                .join("; ")
        })
        .unwrap_or_default();
    let queued = value["queued"].as_bool().unwrap_or(false);
    let artist = value["artist"].as_str().filter(|value| !value.is_empty());
    let russian = crate::config::language_is_russian();
    let head = if queued {
        match artist {
            Some(artist) if russian => {
                format!("Поставил в очередь сет по {artist}: {count} треков.")
            }
            Some(artist) => format!("Queued a set by {artist}: {count} tracks."),
            None if russian => format!("Поставил в очередь подборку: {count} треков."),
            None => format!("Queued a set: {count} tracks."),
        }
    } else {
        match artist {
            Some(artist) if russian => format!("Собрал и включил сет по {artist}: {count} треков."),
            Some(artist) => format!("Playing a set by {artist}: {count} tracks."),
            None if russian => format!("Собрал и включил подборку: {count} треков."),
            None => format!("Playing a set: {count} tracks."),
        }
    };
    if preview.is_empty() {
        Ok(head)
    } else if queued {
        Ok(format!(
            "{head} {}",
            if russian {
                format!("Первые: {preview}.")
            } else {
                format!("First up: {preview}.")
            }
        ))
    } else {
        Ok(format!(
            "{head} {}",
            if russian {
                format!("Начал с: {preview}.")
            } else {
                format!("Starting with: {preview}.")
            }
        ))
    }
}

fn get_time() -> String {
    chrono::Local::now().format("%H:%M, %d %B %Y").to_string()
}

async fn run_sp(args: &[&str]) -> Result<String> {
    let output = sp_command()
        .args(args)
        .output()
        .await
        .context("failed to run sp.cmd")?;
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if !output.status.success() {
        anyhow::bail!(
            "Spotify CLI: {}",
            truncate(format!("{stdout} {stderr}").trim(), 300)
        );
    }
    if stdout.is_empty() {
        Ok("Готово.".to_string())
    } else {
        Ok(stdout)
    }
}

async fn run_sp_stdin(args: &[&str], input: &str) -> Result<String> {
    let mut command = sp_command();
    command
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().context("failed to run sp.cmd")?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(input.as_bytes()).await?;
    }
    let output = child.wait_with_output().await?;
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    // build-set reports failures as JSON on stdout; keep it for the caller.
    if !output.status.success() && !stdout.starts_with('{') {
        anyhow::bail!(
            "Spotify CLI: {}",
            truncate(format!("{stdout} {stderr}").trim(), 300)
        );
    }
    Ok(stdout)
}

async fn spotify_queue(action: &str, query: &str, user_query: &str) -> Result<String> {
    if let Some(result) = crate::mcp::call(
        "mcp__spotify__queue",
        &json!({ "action": action, "query": query, "user_query": user_query }),
    )
    .await
    {
        return result;
    }
    match action {
        "list" => run_sp(&["queue-list"]).await,
        _ => {
            if query.trim().is_empty() {
                anyhow::bail!("не указан трек для очереди");
            }
            run_sp(&["queue", query.trim()]).await
        }
    }
}

async fn spotify_control(command: &str, value: Option<i64>) -> Result<String> {
    match command {
        "pause" | "resume" | "next" | "prev" => spotify_transport(command).await,
        "current" => {
            if let Ok(Some(now)) = crate::windows_media::now_playing(true).await
                && now.is_spotify()
            {
                return Ok(describe_now_playing(&now));
            }
            run_sp(&["current"]).await
        }
        "volume" => {
            let volume = value.ok_or_else(|| anyhow::anyhow!("volume требует value 0..100"))?;
            if !(0..=100).contains(&volume) {
                anyhow::bail!("volume должен быть 0..100");
            }
            run_sp(&["volume", &volume.to_string()]).await
        }
        "seek" => {
            let seconds = value.ok_or_else(|| anyhow::anyhow!("seek требует value в секундах"))?;
            let position = format!("{}ms", seconds.max(0) * 1000);
            run_sp(&["seek", &position]).await
        }
        "shuffle_on" => run_sp(&["shuffle", "on"]).await,
        "shuffle_off" => run_sp(&["shuffle", "off"]).await,
        "repeat_track" => run_sp(&["repeat", "track"]).await,
        "repeat_context" => run_sp(&["repeat", "context"]).await,
        "repeat_off" => run_sp(&["repeat", "off"]).await,
        "ai_dj" => {
            shell_start("spotify:playlist:37i9dQZF1EYkqdzj48dyYq")
                .spawn()
                .context("failed to open Spotify AI DJ")?;
            tokio::time::sleep(Duration::from_millis(1500)).await;
            let _ = run_sp(&["resume"]).await;
            Ok("AI DJ включён, всё работает.".to_string())
        }
        "automix" | "crossfade" | "smart_shuffle" => Ok(
            "Это настройка клиента Spotify, Web API её не переключает. Открой Настройки Spotify → Воспроизведение.".to_string(),
        ),
        other => anyhow::bail!("неизвестная команда: {other}"),
    }
}

fn spotify_action(command: &str) -> Option<&'static str> {
    match command {
        "pause" => Some("pause"),
        "resume" => Some("play"),
        "next" => Some("next"),
        "prev" => Some("previous"),
        _ => None,
    }
}

async fn spotify_transport(command: &str) -> Result<String> {
    let before = windows_media::now_playing(true)
        .await
        .ok()
        .flatten()
        .filter(windows_media::NowPlaying::is_spotify);
    let Some(before) = before else {
        // SMTC has no Spotify session; the CLI is the only remaining path.
        return run_sp(&[command]).await;
    };
    if let Some(message) = spotify_smtc(command, &before).await {
        return Ok(message);
    }
    spotify_fallback(command, &before).await
}

async fn spotify_smtc(command: &str, before: &windows_media::NowPlaying) -> Option<String> {
    let action = spotify_action(command)?;
    match windows_media::control(action, true).await {
        Ok(true)
            if windows_media::confirm_action(action, before, true)
                .await
                .is_some() =>
        {
            Some(
                match command {
                    "pause" => "Пауза.",
                    "resume" => "Играет.",
                    "next" => "Следующий трек.",
                    "prev" => "Предыдущий трек.",
                    _ => "Готово.",
                }
                .to_string(),
            )
        }
        _ => None,
    }
}

async fn spotify_fallback(command: &str, before: &windows_media::NowPlaying) -> Result<String> {
    let output = run_sp(&[command]).await?;
    let Some(action) = spotify_action(command) else {
        return Ok(output);
    };
    if windows_media::confirm_action(action, before, true)
        .await
        .is_some()
    {
        return Ok(output);
    }
    match windows_media::now_playing(true).await {
        Ok(Some(now)) if action == "pause" && now.status == "playing" => {
            anyhow::bail!("Spotify всё ещё играет после команды паузы.");
        }
        Ok(Some(now)) if action == "play" && now.status != "playing" => {
            anyhow::bail!("Spotify всё ещё на паузе после команды воспроизведения.");
        }
        _ => {}
    }
    Ok(match command {
        "pause" => "Команда паузы отправлена, но Spotify не подтвердил её.",
        "resume" => "Команда воспроизведения отправлена, но Spotify не подтвердил её.",
        "next" | "prev" => "Команда отправлена, но Spotify не подтвердил смену трека.",
        _ => "Команда отправлена.",
    }
    .to_string())
}

fn describe_now_playing(now: &windows_media::NowPlaying) -> String {
    let app = if now.is_spotify() {
        "Spotify".to_string()
    } else if !now.app_id.trim().is_empty() {
        now.app_id.clone()
    } else {
        "медиаплеер".to_string()
    };
    let status = match now.status.as_str() {
        "playing" => "играет",
        "paused" => "на паузе",
        "stopped" => "остановлено",
        "changing" => "переключается",
        _ => "статус неизвестен",
    };
    let title = now.title.trim();
    let artist = now.artist.trim();
    let album = now.album.trim();
    if title.is_empty() && artist.is_empty() {
        format!("{app}: сейчас ничего не играет ({status}).")
    } else if artist.is_empty() {
        format!("{app}: «{title}» ({status}).")
    } else if album.is_empty() {
        format!("{app}: {artist} — «{title}» ({status}).")
    } else {
        format!("{app}: {artist} — «{title}», альбом «{album}» ({status}).")
    }
}

async fn media_control(action: &str) -> Result<String> {
    match action {
        "now_playing" => match windows_media::now_playing(false).await? {
            Some(now) => Ok(describe_now_playing(&now)),
            None => Ok("Сейчас нет активного медиаплеера.".to_string()),
        },
        "play" | "pause" | "toggle" | "next" | "previous" => media_transport(action).await,
        other => anyhow::bail!("неизвестное действие media_control: {other}"),
    }
}

async fn media_transport(action: &str) -> Result<String> {
    let before = windows_media::now_playing(false).await.ok().flatten();
    let accepted = windows_media::control(action, false).await.unwrap_or(false);
    match before.as_ref() {
        Some(before) => {
            if accepted
                && windows_media::confirm_action(action, before, false)
                    .await
                    .is_some()
            {
                return Ok(media_success(action).to_string());
            }
        }
        None if accepted => return Ok(media_success(action).to_string()),
        None => {}
    }

    let spotify = match before.as_ref() {
        Some(now) => now.is_spotify(),
        None => matches!(
            windows_media::now_playing(false).await,
            Ok(Some(now)) if now.is_spotify()
        ),
    };
    if !spotify {
        return Ok("Активный медиаплеер не найден или не принял команду.".to_string());
    }

    let command = spotify_media_command(action, before.as_ref());
    match before.as_ref() {
        Some(before) => spotify_fallback(command, before).await,
        None if accepted => Ok("Команда отправлена, но плеер не подтвердил изменение.".to_string()),
        None => run_sp(&[command]).await,
    }
}

fn media_success(action: &str) -> &'static str {
    match action {
        "play" => "Воспроизведение.",
        "pause" => "Пауза.",
        "toggle" => "Переключил воспроизведение.",
        "next" => "Следующий трек.",
        "previous" => "Предыдущий трек.",
        _ => "Готово.",
    }
}

fn spotify_media_command(action: &str, before: Option<&windows_media::NowPlaying>) -> &'static str {
    match action {
        "play" => "resume",
        "pause" => "pause",
        "next" => "next",
        "previous" => "prev",
        "toggle" => match before.map(|now| now.status.as_str()) {
            Some("playing") => "pause",
            Some("paused" | "stopped") => "resume",
            _ => "pause",
        },
        _ => "pause",
    }
}

async fn see_screen_timed(
    client: &reqwest::Client,
    cfg: &Config,
    target: &str,
    question: &str,
) -> (Result<String>, Option<u64>, Option<u64>) {
    let target = match target {
        "screen" => vision::CaptureTarget::Screen,
        _ => vision::CaptureTarget::ActiveWindow,
    };
    let capture_started = Instant::now();
    let capture = match vision::capture(target).await {
        Ok(capture) => capture,
        Err(err) => return (Err(err), None, None),
    };
    let capture_ms = capture
        .capture_ms
        .max(capture_started.elapsed().as_millis() as u64);
    let question = question.trim();
    let (prompt, max_tokens) = if question.is_empty() {
        (
            "Опиши, что видно на экране. Если есть ошибка или непонятный текст, объясни её и подскажи решение."
                .to_string(),
            cfg.max_tokens,
        )
    } else {
        (
            format!(
                "{question}\n\nОтветь по-русски кратко: 1–4 коротких факта по существу, без вступлений и лишних пояснений."
            ),
            cfg.max_tokens.min(350),
        )
    };
    let http_started = Instant::now();
    let answer = llm::analyze_image(client, cfg, &capture.base64_jpeg, &prompt, max_tokens).await;
    let vision_http_ms = http_started.elapsed().as_millis() as u64;
    if cfg.debug {
        eprintln!(
            "[{}] [vision] see_screen {}x{}: capture_ms={capture_ms}ms, vision_http_ms={vision_http_ms}ms, max_tokens={max_tokens}",
            crate::config::log_timestamp(),
            capture.width,
            capture.height
        );
    }
    let result = answer.map(|answer| {
        let title = capture.window_title.trim();
        let title = if title.is_empty() {
            String::new()
        } else {
            format!(", {}", truncate(title, 80))
        };
        format!(
            "Экран {}x{}{}:\n{answer}",
            capture.width, capture.height, title
        )
    });
    (result, Some(capture_ms), Some(vision_http_ms))
}

const MAX_PAGE_BYTES: usize = 512 * 1024;

async fn fetch_page(url: &str) -> Result<String> {
    let url = validate_http_url(url)?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()?;
    let response = client
        .get(&url)
        .header(reqwest::header::USER_AGENT, USER_AGENT)
        .send()
        .await?;
    if !response.status().is_success() {
        anyhow::bail!("HTTP {}", response.status());
    }

    let mut body = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk?;
        let remaining = MAX_PAGE_BYTES.saturating_sub(body.len());
        if remaining == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
        if body.len() >= MAX_PAGE_BYTES {
            break;
        }
    }

    let text = html_to_text(&String::from_utf8_lossy(&body));
    if text.is_empty() {
        anyhow::bail!("страница не содержит читаемого текста");
    }
    Ok(format!("{url}\n{text}"))
}

fn validate_http_url(raw: &str) -> Result<String> {
    let raw = raw.trim();
    let parsed = reqwest::Url::parse(raw).with_context(|| format!("неверный URL: {raw}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        anyhow::bail!("разрешены только http/https ссылки");
    }
    Ok(parsed.to_string())
}

fn html_to_text(html: &str) -> String {
    let script = Regex::new(r"(?is)<script\b[^>]*>.*?</script>").unwrap();
    let style = Regex::new(r"(?is)<style\b[^>]*>.*?</style>").unwrap();
    let noscript = Regex::new(r"(?is)<noscript\b[^>]*>.*?</noscript>").unwrap();
    let comments = Regex::new(r"(?s)<!--.*?-->").unwrap();

    let text = script.replace_all(html, " ");
    let text = style.replace_all(&text, " ");
    let text = noscript.replace_all(&text, " ");
    let text = comments.replace_all(&text, " ");
    truncate(&strip_tags(&text), 6_000)
}

fn memory_store() -> Result<&'static memory::MemoryStore> {
    memory::global().context("память не инициализирована")
}

fn format_memories(items: &[memory::Memory]) -> String {
    if items.is_empty() {
        return "Память пуста.".to_string();
    }
    let mut out = String::from("Память:\n");
    for item in items {
        out.push_str(&format!(
            "#{} [{}] {}\n",
            item.id,
            item.category,
            truncate(&item.content.replace('\n', " "), 200)
        ));
    }
    out.trim_end().to_string()
}

fn format_notes(notes: &[memory::Note]) -> String {
    if notes.is_empty() {
        return "Заметок нет.".to_string();
    }
    let mut out = String::from("Заметки:\n");
    for note in notes {
        out.push_str(&format!(
            "#{} [{}] {}\n",
            note.id,
            if note.done { "x" } else { " " },
            truncate(&note.content.replace('\n', " "), 200)
        ));
    }
    out.trim_end().to_string()
}

fn format_reminders(reminders: &[memory::Reminder]) -> String {
    if reminders.is_empty() {
        return "Активных напоминаний нет.".to_string();
    }
    let mut out = String::from("Активные напоминания:\n");
    for reminder in reminders {
        out.push_str(&format!(
            "#{} {} — «{}»\n",
            reminder.id,
            reminder.local_time(),
            truncate(&reminder.label.replace('\n', " "), 160)
        ));
    }
    out.trim_end().to_string()
}

fn required_id(args: &Value) -> Result<i64> {
    args["id"].as_i64().context("нужен id (целое число)")
}

fn memory_tool(args: &Value) -> Result<String> {
    let store = memory_store()?;
    match args["action"].as_str().unwrap_or("") {
        "save" => {
            let content = args["content"].as_str().unwrap_or("").trim();
            let category = args["category"].as_str().unwrap_or("general").trim();
            let category = if category.is_empty() {
                "general"
            } else {
                category
            };
            let id = store.save_memory(category, content)?;
            Ok(format!(
                "Запомнил #{id} [{category}] {}",
                truncate(content, 200)
            ))
        }
        "search" | "list" => {
            let query = args["query"].as_str().unwrap_or("");
            let limit = args["limit"].as_u64().unwrap_or(12) as usize;
            let items = store.search_memories(query, limit)?;
            Ok(format_memories(&items))
        }
        "delete" => {
            let id = required_id(args)?;
            if store.delete_memory(id)? {
                Ok(format!("Удалил запись памяти #{id}."))
            } else {
                Ok(format!("Запись памяти #{id} не найдена."))
            }
        }
        other => anyhow::bail!("неизвестное действие memory: {other}"),
    }
}

fn notes_tool(args: &Value) -> Result<String> {
    let store = memory_store()?;
    match args["action"].as_str().unwrap_or("") {
        "add" => {
            let content = args["content"].as_str().unwrap_or("").trim();
            let id = store.add_note(content)?;
            Ok(format!(
                "Заметка #{id} сохранена: {}",
                truncate(content, 200)
            ))
        }
        "list" => Ok(format_notes(&store.list_notes()?)),
        "done" => {
            let id = required_id(args)?;
            if store.complete_note(id)? {
                Ok(format!("Заметка #{id} выполнена."))
            } else {
                Ok(format!("Заметка #{id} не найдена или уже выполнена."))
            }
        }
        "delete" => {
            let id = required_id(args)?;
            if store.delete_note(id)? {
                Ok(format!("Удалил заметку #{id}."))
            } else {
                Ok(format!("Заметка #{id} не найдена."))
            }
        }
        other => anyhow::bail!("неизвестное действие notes: {other}"),
    }
}

fn timers_tool(args: &Value) -> Result<String> {
    let store = memory_store()?;
    match args["action"].as_str().unwrap_or("") {
        "set_timer" => {
            let duration = args["duration_secs"]
                .as_i64()
                .context("нужен duration_secs (целое число секунд)")?;
            let label = args["label"].as_str().unwrap_or("").trim();
            let label = if label.is_empty() {
                format!("Таймер на {duration} с")
            } else {
                label.to_string()
            };
            let reminder = store.set_timer(duration, &label)?;
            Ok(format!(
                "Таймер #{} поставлен на {} — «{}».",
                reminder.id,
                reminder.local_time(),
                reminder.label
            ))
        }
        "set_reminder" => {
            let at_local = args["at_local"]
                .as_str()
                .context("нужен at_local: HH:MM или YYYY-MM-DD HH:MM")?;
            let label = args["label"].as_str().unwrap_or("").trim();
            let label = if label.is_empty() {
                "Напоминание".to_string()
            } else {
                label.to_string()
            };
            let reminder = store.set_reminder(at_local, &label)?;
            Ok(format!(
                "Напоминание #{} на {} — «{}».",
                reminder.id,
                reminder.local_time(),
                reminder.label
            ))
        }
        "list" => Ok(format_reminders(&store.list_reminders()?)),
        "cancel" => {
            let id = required_id(args)?;
            if store.cancel_reminder(id)? {
                Ok(format!("Отменил напоминание #{id}."))
            } else {
                Ok(format!("Активное напоминание #{id} не найдено."))
            }
        }
        other => anyhow::bail!("неизвестное действие timers: {other}"),
    }
}

async fn spotify_dj(prompt: &str) -> Result<String> {
    let prompt = prompt.trim();
    if prompt.is_empty() {
        anyhow::bail!("пустой запрос к DJ");
    }

    let low = prompt.to_lowercase();
    let mood = if low.contains("бодр")
        || low.contains("энерг")
        || low.contains("upbeat")
        || low.contains("energetic")
    {
        Some("upbeat energetic")
    } else if low.contains("спокой")
        || low.contains("расслаб")
        || low.contains("chill")
        || low.contains("calm")
    {
        Some("chill relax")
    } else if low.contains("груст") || low.contains("sad") {
        Some("sad songs")
    } else if low.contains("весел") || low.contains("happy") {
        Some("happy")
    } else if low.contains("романт") || low.contains("romantic") {
        Some("romantic")
    } else if low.contains("джаз") || low.contains("jazz") {
        Some("jazz")
    } else if low.contains("рэп") || low.contains("rap") || low.contains("хип") {
        Some("rap hip hop")
    } else if low.contains("рок") || low.contains("rock") {
        Some("rock")
    } else if low.contains("поп") || low.contains("pop") {
        Some("pop")
    } else if low.contains("фон") || low.contains("background") {
        Some("background")
    } else {
        None
    };

    let cleaned = prompt
        .replace("включи", "")
        .replace("поставь", "")
        .replace("музыку", "")
        .replace("что-нибудь", "")
        .replace("что-то", "")
        .replace("пожалуйста", "")
        .trim()
        .to_string();

    let query = match mood {
        Some(mood) => format!("{mood} playlist"),
        None if !cleaned.is_empty() => cleaned,
        None => prompt.to_string(),
    };

    if let Some(result) = crate::mcp::call(
        "mcp__spotify__play",
        &json!({ "query": query.as_str(), "user_query": prompt }),
    )
    .await
    {
        match result {
            Ok(text) => return Ok(format!("DJ принял запрос «{prompt}». {text}")),
            Err(err) => eprintln!("MCP spotify dj: {err}"),
        }
    }

    let result = run_sp(&["play", query.as_str()]).await?;
    Ok(format!("DJ принял запрос «{prompt}». {result}"))
}

async fn spotify_devices(action: &str, target: &str) -> Result<String> {
    match action {
        "list" => run_sp(&["devices"]).await,
        "transfer" => {
            if target.trim().is_empty() {
                anyhow::bail!("укажи target: pc, phone или имя устройства");
            }
            run_sp(&["transfer", target.trim()]).await
        }
        other => anyhow::bail!("неизвестное действие: {other}"),
    }
}

fn tool_root(cfg: &Config) -> PathBuf {
    std::fs::canonicalize(&cfg.tool_root).unwrap_or_else(|_| cfg.tool_root.clone())
}

fn resolve_existing(cfg: &Config, raw: &str) -> Result<PathBuf> {
    let root = tool_root(cfg);
    let raw = raw.trim();
    let candidate = if raw.is_empty() {
        root.clone()
    } else if Path::new(raw).is_absolute() {
        PathBuf::from(raw)
    } else {
        root.join(raw)
    };
    let resolved = std::fs::canonicalize(&candidate)
        .with_context(|| format!("путь не найден: {}", candidate.display()))?;
    if !resolved.starts_with(&root) {
        anyhow::bail!("путь вне разрешённой папки: {}", root.display());
    }
    Ok(resolved)
}

fn resolve_for_write(cfg: &Config, raw: &str) -> Result<PathBuf> {
    let root = tool_root(cfg);
    let raw = raw.trim();
    if raw.is_empty() {
        anyhow::bail!("не указан путь");
    }
    let candidate = if Path::new(raw).is_absolute() {
        PathBuf::from(raw)
    } else {
        root.join(raw)
    };
    let parent = candidate.parent().unwrap_or(&root).to_path_buf();
    if !parent.exists() {
        std::fs::create_dir_all(&parent)?;
    }
    let parent = std::fs::canonicalize(&parent)?;
    if !parent.starts_with(&root) {
        anyhow::bail!("путь вне разрешённой папки: {}", root.display());
    }
    Ok(parent.join(candidate.file_name().unwrap_or_default()))
}

fn read_file(cfg: &Config, path: &str) -> Result<String> {
    if path.trim().is_empty() {
        anyhow::bail!("не указан путь");
    }
    let path = resolve_existing(cfg, path)?;
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("не удалось прочитать {}", path.display()))?;
    Ok(truncate(&text, 20000))
}

fn write_file(cfg: &Config, path: &str, content: &str) -> Result<String> {
    if content.len() > 100_000 {
        anyhow::bail!("файл больше 100 КБ");
    }
    let path = resolve_for_write(cfg, path)?;
    std::fs::write(&path, content)
        .with_context(|| format!("не удалось записать {}", path.display()))?;
    Ok(format!(
        "Записал {} ({} байт)",
        path.display(),
        content.len()
    ))
}

fn list_dir(cfg: &Config, path: &str) -> Result<String> {
    let path = resolve_existing(cfg, path)?;
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(&path)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_string();
        entries.push(if entry.file_type()?.is_dir() {
            format!("{name}/")
        } else {
            name
        });
    }
    entries.sort();
    Ok(if entries.is_empty() {
        "(пусто)".to_string()
    } else {
        entries.join("\n")
    })
}

/// UTF-16LE base64 payload for `powershell.exe -EncodedCommand`.
pub(crate) fn encode_powershell_command(command: &str) -> String {
    let utf16: Vec<u8> = command
        .encode_utf16()
        .flat_map(|unit| unit.to_le_bytes())
        .collect();
    base64::engine::general_purpose::STANDARD.encode(utf16)
}

fn xml_unescape(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('&') {
        output.push_str(&rest[..start]);
        rest = &rest[start..];
        let Some(end) = rest.find(';') else {
            output.push_str(rest);
            return output;
        };
        let entity = &rest[1..end];
        let decoded = match entity {
            "lt" => Some('<'),
            "gt" => Some('>'),
            "amp" => Some('&'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                u32::from_str_radix(&entity[2..], 16)
                    .ok()
                    .and_then(char::from_u32)
            }
            _ if entity.starts_with('#') => {
                entity[1..].parse::<u32>().ok().and_then(char::from_u32)
            }
            _ => None,
        };
        match decoded {
            Some(ch) => output.push(ch),
            None => output.push_str(&rest[..=end]),
        }
        rest = &rest[end + 1..];
    }
    output.push_str(rest);
    output
}

fn decode_clixml_text(text: &str) -> String {
    xml_unescape(text)
        .replace("_x000D__x000A_", "\n")
        .replace("_x000D_", "\r")
        .replace("_x000A_", "\n")
        .replace("_x0009_", "\t")
}

/// PowerShell serializes stderr as CLIXML when it is redirected. Decode the
/// textual error records so the model sees the message, not XML noise.
fn strip_clixml(text: &str) -> String {
    let text = text.trim_start_matches('\u{feff}');
    if !text.contains("#< CLIXML") && !text.contains("<Objs") {
        return text.to_string();
    }

    static RECORD: OnceLock<Regex> = OnceLock::new();
    let record = RECORD.get_or_init(|| Regex::new(r"(?s)<S(?:\s[^>]*)?>(.*?)</S>").unwrap());
    let mut decoded = String::new();
    for capture in record.captures_iter(text) {
        let line = decode_clixml_text(&capture[1]);
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if !decoded.is_empty() {
            decoded.push('\n');
        }
        decoded.push_str(line);
    }
    if !decoded.trim().is_empty() {
        return decoded.trim().to_string();
    }

    let without_marker = text.replace("#< CLIXML", "");
    let Some(start) = without_marker.find("<Objs") else {
        return without_marker.trim().to_string();
    };
    let end = without_marker
        .rfind("</Objs>")
        .map(|index| index + "</Objs>".len())
        .unwrap_or(without_marker.len());
    format!("{}{}", &without_marker[..start], &without_marker[end..])
        .trim()
        .to_string()
}

async fn run_command(cfg: &Config, command: &str, cwd: &str, shell: &str) -> Result<String> {
    let command = command.trim();
    if command.is_empty() {
        anyhow::bail!("пустая команда");
    }
    let shell = shell.trim().to_lowercase();
    let shell = if shell.is_empty() {
        "powershell".to_string()
    } else {
        shell
    };
    if !matches!(shell.as_str(), "powershell" | "cmd") {
        anyhow::bail!("неизвестный shell: {shell} (ожидается powershell или cmd)");
    }
    let low = command.to_lowercase();
    if shell == "powershell" && low.contains("-noexit") {
        anyhow::bail!("-NoExit запрещён: команда не должна висеть в интерактивной сессии");
    }
    if cfg.app_settings.services.shell_mode == "confirm" {
        let approved = crate::confirm::request(
            "Подтвердите выполнение команды".to_string(),
            format!("{shell}: {command}"),
        )
        .await;
        if !approved {
            anyhow::bail!("выполнение команды не подтверждено пользователем");
        }
    } else {
        const BLOCKED: &[&str] = &[
            "format ",
            "shutdown",
            "rm -rf /",
            "del /s",
            "rd /s",
            "git push --force",
            "remove-item -recurse",
            "cipher /w",
        ];
        // Extra guardrails for the "only safe commands" mode.
        const SAFE_BLOCKED: &[&str] = &[
            "remove-item",
            " rm ",
            "rm -",
            " del ",
            "erase ",
            "rd ",
            "rmdir ",
            "reg add",
            "reg delete",
            "bcdedit",
            "diskpart",
            "takeown",
            "icacls",
            "schtasks",
            "taskkill",
            "stop-process",
            "set-executionpolicy",
            "invoke-expression",
            "iex ",
            "downloadstring",
            "net user",
            "sc delete",
            "wmic ",
        ];
        let leading = low.trim_start();
        const SAFE_PREFIXES: &[&str] = &[
            "rm ",
            "rmdir ",
            "del ",
            "erase ",
            "rd ",
            "taskkill ",
            "stop-process ",
            "wmic ",
            "iex ",
            "invoke-expression ",
            "reg ",
            "sc ",
            "schtasks ",
            "takeown ",
            "icacls ",
            "diskpart ",
            "bcdedit ",
        ];
        if BLOCKED.iter().any(|bad| low.contains(bad))
            || SAFE_BLOCKED.iter().any(|bad| low.contains(bad))
            || SAFE_PREFIXES.iter().any(|bad| leading.starts_with(bad))
        {
            anyhow::bail!(
                "команда заблокирована в безопасном режиме; включите подтверждение команд в настройках"
            );
        }
    }

    let workdir = if cwd.trim().is_empty() {
        tool_root(cfg)
    } else {
        resolve_existing(cfg, cwd)?
    };
    eprintln!(
        "[{}]   [exec:{shell}] {command}  (cwd: {})",
        crate::config::log_timestamp(),
        workdir.display()
    );

    let mut process = if shell == "powershell" {
        // EncodedCommand avoids cmd.exe quote mangling and temporary .ps1
        // files. Set UTF-8 output explicitly for Cyrillic command output.
        let script = format!(
            "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8\n\
             $OutputEncoding = [System.Text.Encoding]::UTF8\n{}",
            command
        );
        let encoded = encode_powershell_command(&script);
        let mut process = tokio::process::Command::new("powershell.exe");
        process.args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-EncodedCommand",
            &encoded,
        ]);
        process
    } else {
        let command_line = format!("chcp 65001>nul & {command}");
        let mut process = tokio::process::Command::new("cmd");
        process.args(["/C", &command_line]);
        process
    };
    process.current_dir(&workdir);
    #[cfg(windows)]
    process.creation_flags(CREATE_NO_WINDOW);
    let output = tokio::time::timeout(Duration::from_secs(30), process.output())
        .await
        .map_err(|_| anyhow::anyhow!("команда превысила 30 секунд"))??;

    let mut text = String::new();
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = strip_clixml(String::from_utf8_lossy(&output.stderr).trim());
    if !stdout.is_empty() {
        text.push_str(&stdout);
    }
    if !stderr.is_empty() {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&stderr);
    }
    if text.is_empty() {
        text = format!("exit code {}", output.status.code().unwrap_or(-1));
    }
    Ok(truncate(&text, 4000))
}

/// Classify the result of a generic HTTP probe before launching a browser.
/// 404/410 and 5xx pages are rejected; auth/rate-limit/other 4xx responses
/// still launch with a warning because the browser may pass a challenge that
/// a direct API-style probe cannot.
fn classify_url_check_status(status: u16) -> std::result::Result<Option<String>, String> {
    match status {
        404 | 410 => Err(format!("страница не найдена (HTTP {status})")),
        500..=599 => Err(format!("сервер временно недоступен (HTTP {status})")),
        401 | 403 | 429 => Ok(Some(format!(
            "проверка вернула HTTP {status}; возможно, требуется вход или доступ ограничен"
        ))),
        200..=399 => Ok(None),
        _ => Ok(Some(format!("проверка вернула HTTP {status}"))),
    }
}

async fn verify_url_before_open(
    client: &reqwest::Client,
    url: &reqwest::Url,
) -> Result<Option<String>> {
    let response = client
        .get(url.clone())
        .header(reqwest::header::USER_AGENT, USER_AGENT)
        .header(
            reqwest::header::ACCEPT,
            "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
        )
        .header(
            reqwest::header::ACCEPT_LANGUAGE,
            "ru-RU,ru;q=0.9,en-US;q=0.8,en;q=0.7",
        )
        .timeout(Duration::from_secs(7))
        .send()
        .await
        .map_err(|err| anyhow::anyhow!("не удалось проверить ссылку {url}: {err}"))?;
    classify_url_check_status(response.status().as_u16())
        .map_err(|reason| anyhow::anyhow!("{reason}: {url}"))
}

async fn open_url(
    client: &reqwest::Client,
    cfg: &Config,
    url: &str,
    browser: &str,
    monitor: Option<u32>,
    focus: bool,
) -> Result<String> {
    let url = url.trim();
    let parsed =
        reqwest::Url::parse(url).map_err(|err| anyhow::anyhow!("некорректная ссылка: {err}"))?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        anyhow::bail!("разрешены только http/https ссылки");
    }
    let warning = verify_url_before_open(client, &parsed).await?;
    let browser = browser.trim();
    let before = pc_control::active_window().await.ok();
    let opened = if browser.is_empty() {
        pc_control::open_external_url(parsed.as_str()).await?;
        format!("Открыл {url}")
    } else {
        let configured = configured_apps(cfg)?;
        pc_control::open_external_url_in_browser(browser, parsed.as_str(), configured).await?
    };
    let mut placement = String::new();
    if monitor.is_some() || focus {
        let host = parsed
            .host_str()
            .unwrap_or("")
            .trim_start_matches("www.")
            .to_lowercase();
        let target = wait_for_opened_browser_window(
            if browser.is_empty() {
                None
            } else {
                Some(browser)
            },
            &host,
            before.as_ref(),
            Duration::from_millis(2000),
        )
        .await;
        if let Some(target) = target {
            if let Some(monitor) = monitor {
                let mut outcome =
                    pc_control::move_window_to_monitor(&target, monitor, "full", false).await?;
                for _ in 0..8 {
                    if !matches!(outcome, pc_control::WindowActionOutcome::NotFound) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(120)).await;
                    outcome =
                        pc_control::move_window_to_monitor(&target, monitor, "full", false).await?;
                }
                placement = format!(
                    " {}",
                    format_window_outcome("move_to_monitor", &target, outcome)
                );
            } else {
                let outcome = pc_control::window_action("focus", &target).await?;
                placement = format!(" {}", format_window_outcome("focus", &target, outcome));
            }
        } else if let Some(monitor) = monitor {
            placement = format!(
                " Окно браузера не появилось за 2 с — перенести на монитор {monitor} не удалось."
            );
        }
    }
    Ok(match warning {
        Some(warning) => format!("{opened}{placement} ({warning})"),
        None => format!("{opened}{placement}"),
    })
}

async fn wait_for_opened_browser_window(
    browser: Option<&str>,
    host: &str,
    before: Option<&pc_control::WindowInfo>,
    timeout: Duration,
) -> Option<String> {
    let started = Instant::now();
    let mut last_changed: Option<String> = None;
    loop {
        if let Ok(active) = pc_control::active_window().await {
            let matches_browser = browser
                .filter(|name| !name.trim().is_empty())
                .is_some_and(|name| pc_control::window_matches(name, &active));
            let title_lower = active.title.to_lowercase();
            let matches_host = !host.is_empty() && title_lower.contains(host);
            let changed =
                before.is_none_or(|old| old.title != active.title || old.process != active.process);
            if matches_browser && (matches_host || changed || browser.is_none()) {
                return Some(active.title);
            }
            if browser.is_none() && (matches_host || changed) {
                return Some(active.title);
            }
            if changed {
                last_changed = Some(active.title.clone());
            }
            if started.elapsed() >= timeout && (matches_browser || changed || matches_host) {
                return Some(active.title);
            }
        }
        if started.elapsed() >= timeout {
            break;
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
    last_changed.or_else(|| browser.map(str::to_string))
}

/// Open an HTTP(S) URL in the user's default browser via ShellExecuteW. Shared
/// by the model `open_url` tool and the desktop source chips. Never shells out
/// to `explorer.exe` (which can open Documents instead of the URL).
pub async fn open_external_url(url: &str) -> Result<()> {
    pc_control::open_external_url(url).await
}

async fn get_weather(client: &reqwest::Client, city: &str) -> Result<String> {
    if city.trim().is_empty() {
        anyhow::bail!("empty city");
    }

    let geo: Value = client
        .get("https://geocoding-api.open-meteo.com/v1/search")
        .query(&[
            ("name", city),
            ("count", "1"),
            ("language", "ru"),
            ("format", "json"),
        ])
        .send()
        .await?
        .json()
        .await?;

    let Some(place) = geo["results"].as_array().and_then(|a| a.first()) else {
        anyhow::bail!("город «{city}» не найден");
    };

    let lat = place["latitude"]
        .as_f64()
        .context("no latitude in geocoding response")?;
    let lon = place["longitude"]
        .as_f64()
        .context("no longitude in geocoding response")?;
    let name = place["name"].as_str().unwrap_or(city);

    let weather: Value = client
        .get("https://api.open-meteo.com/v1/forecast")
        .query(&[
            ("latitude", lat.to_string()),
            ("longitude", lon.to_string()),
            (
                "current",
                "temperature_2m,apparent_temperature,weather_code,wind_speed_10m".to_string(),
            ),
            ("daily", "sunrise,sunset".to_string()),
            ("timezone", "auto".to_string()),
        ])
        .send()
        .await?
        .json()
        .await?;

    let current = &weather["current"];
    let temp = current["temperature_2m"].as_f64().unwrap_or(f64::NAN);
    let feels = current["apparent_temperature"].as_f64().unwrap_or(f64::NAN);
    let wind = current["wind_speed_10m"].as_f64().unwrap_or(f64::NAN);
    let code = current["weather_code"].as_i64().unwrap_or(-1);

    let sunset = weather["daily"]["sunset"]
        .as_array()
        .and_then(|items| items.first())
        .and_then(Value::as_str)
        .and_then(|value| value.split('T').nth(1))
        .map(|time| time.get(..5).unwrap_or(time).to_string());

    let mut text = format!(
        "{name}: {:.0}°C (ощущается как {:.0}°C), {}, ветер {:.0} км/ч.",
        temp,
        feels,
        weather_text(code),
        wind
    );
    if let Some(sunset) = sunset {
        text.push_str(&format!(" Закат в {sunset}."));
    }
    Ok(text)
}

fn weather_text(code: i64) -> &'static str {
    match code {
        0 => "ясно",
        1..=3 => "переменная облачность",
        45 | 48 => "туман",
        51..=57 => "морось",
        61..=67 => "дождь",
        71..=77 => "снег",
        80..=82 => "ливни",
        85 | 86 => "снегопад",
        95..=99 => "гроза",
        _ => "без данных",
    }
}

fn rss_item_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?s)<item>.*?<title>(.*?)</title>.*?<link>(.*?)</link>.*?</item>").unwrap()
    })
}

fn strip_cdata(text: &str) -> String {
    text.replace("<![CDATA[", "")
        .replace("]]>", "")
        .trim()
        .to_string()
}

fn ddg_link_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?s)<a[^>]*class="result__a"[^>]*href="([^"]+)"[^>]*>(.*?)</a>"#).unwrap()
    })
}

fn ddg_snippet_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?s)class="result__snippet"[^>]*>(.*?)</(?:a|div)>"#).unwrap())
}

fn clean_ddg_url(href: &str) -> String {
    let decoded = decode_entities(href);
    if let Some(pos) = decoded.find("uddg=") {
        let rest = &decoded[pos + 5..];
        let encoded = rest.split('&').next().unwrap_or(rest);
        if let Ok(url) = urlencoding::decode(encoded) {
            return url.into_owned();
        }
    }
    if decoded.starts_with("//") {
        format!("https:{decoded}")
    } else {
        decoded
    }
}

fn h2_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?s)<h2[^>]*>\s*<a[^>]*href="([^"]+)"[^>]*>(.*?)</a>"#).unwrap()
    })
}

fn p_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?s)<p[^>]*>(.*?)</p>").unwrap())
}

fn clean_bing_url(href: &str) -> String {
    let decoded = decode_entities(href);
    if let Some(pos) = decoded.find("u=a1") {
        let rest = &decoded[pos + 2..];
        let encoded = rest.split('&').next().unwrap_or(rest);
        let encoded = encoded.strip_prefix("a1").unwrap_or(encoded);
        if let Some(url) = base64_decode(encoded) {
            return url;
        }
    }
    decoded
}

fn base64_decode(input: &str) -> Option<String> {
    let mut text = input.replace('-', "+").replace('_', "/");
    while text.len() % 4 != 0 {
        text.push('=');
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(text)
        .ok()?;
    String::from_utf8(bytes).ok()
}

fn strip_tags(html: &str) -> String {
    let no_tags = Regex::new(r"<[^>]+>").unwrap().replace_all(html, " ");
    let decoded = decode_entities(&no_tags);
    decoded.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn decode_entities(text: &str) -> String {
    text.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#x27;", "'")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let cut: String = text.chars().take(max).collect();
    format!("{cut}…")
}

#[cfg(test)]
mod tests {
    use super::{
        classify_url_check_status, dated_snippet, encode_powershell_command, extract_sources,
        filter_or_keep, format_github_release, github_explicit, github_search, github_terms,
        github_version_tokens, html_to_text, local_playlist_track_with, looks_like_github_query,
        play_set_artists, playlist_hints_from_context, release_matches_version,
        resolve_playlist_name_from, service_tool_allowed, split_artist_names, strip_clixml,
        tavily_lines, validate_http_url, verify_url_before_open, version_digits, web_search,
        wigolo_lines, wigolo_search_cli, wigolo_search_http,
    };
    use crate::aliases::LocalPlaylist;
    use base64::Engine as _;
    use serde_json::json;

    #[test]
    fn parses_tavily_results_into_search_lines() {
        let value = json!({
            "results": [
                {"title": "Rust release", "url": "https://blog.rust-lang.org/2026/01/01", "content": "Notes"},
                {"title": "", "url": "https://ignored.example"},
                {"title": "Other", "url": "https://example.com/page", "content": ""}
            ]
        });

        let lines = tavily_lines(&value);
        assert_eq!(lines.len(), 2);
        assert_eq!(
            lines[0],
            "1. Rust release - https://blog.rust-lang.org/2026/01/01\n   Notes"
        );
        assert_eq!(lines[1], "2. Other - https://example.com/page");
    }

    #[test]
    fn dated_snippet_prepends_publication_date() {
        let item = json!({"published_date": "2026-12-14T10:00:00Z"});
        assert_eq!(
            dated_snippet(&item, "Fresh release notes", 220),
            "[2026-12-14T10:00:00Z] Fresh release notes"
        );
        assert_eq!(
            dated_snippet(&json!({}), "Plain snippet", 220),
            "Plain snippet"
        );
        assert_eq!(
            dated_snippet(&json!({"date": "2026-12-14"}), "", 220),
            "[2026-12-14]"
        );
        assert_eq!(dated_snippet(&json!({}), "", 220), "");
    }

    #[test]
    fn extracts_unique_source_links_from_search_output() {
        let output = concat!(
            "1. Rust release notes - https://blog.rust-lang.org/2026/01/01/rust-1.90\n",
            "   Snippet text\n",
            "2. Duplicate - https://blog.rust-lang.org/2026/01/01/rust-1.90\n",
            "3. Other page - https://example.com/page?q=1"
        );

        let sources = extract_sources(output);
        assert_eq!(sources.len(), 2);
        assert_eq!(sources[0].title, "Rust release notes");
        assert_eq!(
            sources[0].url,
            "https://blog.rust-lang.org/2026/01/01/rust-1.90"
        );
        assert_eq!(sources[0].snippet, "Snippet text");
        assert_eq!(sources[1].title, "Other page");
        assert_eq!(sources[1].url, "https://example.com/page?q=1");
        assert!(sources[1].snippet.is_empty());
    }

    #[test]
    fn extract_sources_supports_unicode_dashes() {
        let output = concat!(
            "1. DuckDuckGo result — https://example.com/ddg\n",
            "   Snippet from DDG\n",
            "2. Bright Data result – https://example.com/bd\n",
            "3. Wikipedia — https://ru.wikipedia.org/wiki/Test"
        );
        let sources = extract_sources(output);
        assert_eq!(sources.len(), 3);
        assert_eq!(sources[0].title, "DuckDuckGo result");
        assert_eq!(sources[0].url, "https://example.com/ddg");
        assert_eq!(sources[0].snippet, "Snippet from DDG");
        assert_eq!(sources[1].url, "https://example.com/bd");
        assert_eq!(sources[2].url, "https://ru.wikipedia.org/wiki/Test");
    }

    #[test]
    fn wigolo_json_is_normalized_for_prompt_and_sources() {
        let payload = json!({
            "status": "ok",
            "results": [
                {
                    "title": "Wigolo repo",
                    "url": "https://github.com/KnockOutEZ/wigolo",
                    "snippet": "Local-first search engine"
                },
                {
                    "title": "No URL",
                    "snippet": "ignored"
                }
            ]
        });
        let lines = wigolo_lines(&payload);
        assert_eq!(lines.len(), 1);
        let text = lines.join("\n");
        assert!(text.starts_with("1. Wigolo repo - https://github.com/KnockOutEZ/wigolo"));
        assert!(text.contains("Local-first search engine"));
        let sources = extract_sources(&text);
        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0].title, "Wigolo repo");
        assert_eq!(sources[0].snippet, "Local-first search engine");
    }

    #[test]
    fn filter_or_keep_never_discards_every_result() {
        let lines = vec!["1. Совсем другой заголовок — https://example.com".to_string()];
        assert_eq!(filter_or_keep("редкий запрос", lines.clone()), lines);
    }

    #[tokio::test]
    async fn wigolo_http_search_parses_daemon_response() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = socket.read(&mut buf).await;
            let body = r#"{"status":"ok","results":[{"title":"Example","url":"https://example.com/a","snippet":"Snippet text"}]}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            socket.write_all(response.as_bytes()).await.unwrap();
        });
        let client = reqwest::Client::new();
        let lines = wigolo_search_http(&client, &format!("http://{addr}"), "test query")
            .await
            .unwrap();
        server.await.unwrap();
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("Example - https://example.com/a"));
        assert!(lines[0].contains("Snippet text"));
    }

    #[tokio::test]
    #[ignore = "live: requires Node.js 22+ and wigolo (local install or npx cache/network)"]
    async fn wigolo_cli_live_search_smoke() {
        let cfg = crate::config::Config::from_env().unwrap();
        let lines = wigolo_search_cli(&cfg, "KnockOutEZ wigolo github")
            .await
            .unwrap();
        assert!(!lines.is_empty(), "wigolo returned no lines");
        let sources = extract_sources(&lines.join("\n"));
        assert!(!sources.is_empty(), "no sources extracted from {lines:?}");
    }

    #[tokio::test]
    #[ignore = "live network: exercises the web_search pipeline through Wigolo"]
    async fn web_search_live_smoke() {
        let mut cfg = crate::config::Config::from_env().unwrap();
        cfg.app_settings.services.search_mode = "wigolo".to_string();
        let client = reqwest::Client::new();
        let output = web_search(&client, &cfg, "KnockOutEZ wigolo github")
            .await
            .unwrap();
        assert!(!output.contains("не дал"), "search failed: {output}");
        let sources = extract_sources(&output);
        assert!(!sources.is_empty(), "no sources extracted from: {output}");
    }

    #[test]
    fn github_query_terms_focus_on_project_and_version() {
        let query = "Что обновилось в форке 0.7.3 widget?";
        assert!(looks_like_github_query(query));
        let (all, notable) = github_terms(query);
        assert!(all.contains(&"widget".to_string()), "all={all:?}");
        assert_eq!(notable, vec!["widget".to_string()]);
        let (_, notable_rewritten) = github_terms(
            "Widget 0.7.3 update changelog Что обновилось в сборке 0.7.3 widget? Ответь кратко по пунктам.",
        );
        assert_eq!(notable_rewritten, vec!["widget".to_string()]);
        assert_eq!(github_version_tokens(query), vec!["0.7.3".to_string()]);
        assert!(looks_like_github_query(
            "Что обновилось в сборке 073 widget?"
        ));
        assert!(github_version_tokens("сборка 073").contains(&"073".to_string()));
        assert_eq!(version_digits("v0.7.3"), "073");
        assert!(!looks_like_github_query("Какая сегодня погода в Москве?"));
        assert!(!looks_like_github_query("Dota 2 patch notes"));
        assert!(github_explicit("Widget changelog"));
    }

    #[test]
    fn github_release_matches_version_and_formats_sources() {
        let release = json!({
            "tag_name": "v0.7.3",
            "name": "Widget v0.7.3",
            "html_url": "https://github.com/example-org/widget/releases/tag/v0.7.3",
            "published_at": "2026-12-14T10:00:00Z",
            "body": "## Fixes\n- Fixed RTX 40 shader\n- Improved frame pacing\n![screen](https://example.com/a.png)"
        });
        assert!(release_matches_version(&release, &["0.7.3".to_string()]));
        assert!(release_matches_version(&release, &["073".to_string()]));
        assert!(!release_matches_version(&release, &["0.7.2".to_string()]));
        let entry = format!(
            "1. {}",
            format_github_release("example-org/widget", &release)
        );
        assert!(entry.contains("GitHub Release · example-org/widget · Widget v0.7.3"));
        assert!(entry.contains("Fixed RTX 40 shader"));
        assert!(!entry.contains("![screen]"));
        let sources = extract_sources(&entry);
        assert_eq!(sources.len(), 1);
        assert_eq!(
            sources[0].url,
            "https://github.com/example-org/widget/releases/tag/v0.7.3"
        );
        assert!(sources[0].snippet.contains("Fixes"));
    }

    #[tokio::test]
    #[ignore = "live GitHub API: resolves ripgrep 14.1.0 release notes"]
    async fn github_search_live_smoke() {
        let cfg = crate::config::Config::from_env().unwrap();
        let client = reqwest::Client::new();
        let lines = github_search(&client, &cfg, "Что обновилось в сборке 14.1.0 ripgrep?")
            .await
            .expect("github search failed");
        let text = lines.join("\n");
        assert!(
            text.to_lowercase().contains("ripgrep"),
            "unexpected: {text}"
        );
        assert!(text.contains("14.1.0"), "unexpected: {text}");
        let sources = extract_sources(&text);
        assert!(
            sources
                .iter()
                .any(|source| source.url.to_lowercase().contains("ripgrep")),
            "sources={sources:?}"
        );
    }

    #[test]
    fn service_toggles_gate_builtin_tools() {
        let mut services = crate::config::ServicesSettings::default();
        assert!(service_tool_allowed(&services, "see_screen"));
        assert!(service_tool_allowed(&services, "web_search"));
        assert!(service_tool_allowed(&services, "run_command"));
        assert!(service_tool_allowed(&services, "mcp__files__read"));
        services.vision = false;
        services.web_search = false;
        services.memory = false;
        services.media = false;
        services.shell = false;
        services.clipboard = false;
        assert!(!service_tool_allowed(&services, "see_screen"));
        assert!(!service_tool_allowed(&services, "web_search"));
        assert!(!service_tool_allowed(&services, "get_weather"));
        assert!(!service_tool_allowed(&services, "memory"));
        assert!(!service_tool_allowed(&services, "timers"));
        assert!(!service_tool_allowed(&services, "media_control"));
        assert!(!service_tool_allowed(&services, "run_command"));
        assert!(!service_tool_allowed(&services, "clipboard"));
        assert!(service_tool_allowed(&services, "open_app"));
        assert!(service_tool_allowed(&services, "mcp__files__read"));
    }

    fn playlists() -> Vec<LocalPlaylist> {
        vec![LocalPlaylist {
            playlist: "Local Mix".to_string(),
            aliases: ["local mix", "localmix", "микс"]
                .iter()
                .map(|alias| alias.to_string())
                .collect(),
        }]
    }

    #[test]
    fn extracts_local_playlist_track_from_config() {
        let playlists = playlists();
        let track = |query: &str| local_playlist_track_with(&playlists, query);

        assert_eq!(
            track("Включи песню localmix, Test Title"),
            Some(("Local Mix".to_string(), "Test Title".to_string()))
        );
        assert_eq!(
            track("Test Title, Local Mix"),
            Some(("Local Mix".to_string(), "Test Title".to_string()))
        );
        assert_eq!(
            track("Local Mix - Test Title"),
            Some(("Local Mix".to_string(), "Test Title".to_string()))
        );
        assert_eq!(
            track("включи мне Test Title, песни Local Mix"),
            Some(("Local Mix".to_string(), "Test Title".to_string()))
        );
    }

    #[test]
    fn local_playlist_matching_uses_configured_entries_only() {
        assert_eq!(
            local_playlist_track_with(&[], "включи localmix, Test Title"),
            None
        );

        let playlists = vec![LocalPlaylist {
            playlist: "Road Trip".to_string(),
            aliases: vec!["роуд".to_string()],
        }];
        assert_eq!(
            local_playlist_track_with(&playlists, "включи песню роуд, Test Title"),
            Some(("Road Trip".to_string(), "Test Title".to_string()))
        );
        assert_eq!(
            local_playlist_track_with(&playlists, "включи песню localmix, Test Title"),
            None
        );
    }

    #[test]
    fn ignores_playlist_and_album_requests() {
        let playlists = playlists();
        assert_eq!(
            local_playlist_track_with(&playlists, "включи плейлист Local Mix"),
            None
        );
        assert_eq!(
            local_playlist_track_with(&playlists, "включи альбом Local Mix"),
            None
        );
        assert_eq!(local_playlist_track_with(&playlists, "Local Mix"), None);
    }

    #[test]
    fn strips_powershell_clixml_noise() {
        let raw = "#< CLIXML\r\n<Objs Version=\"1.1.0.1\" xmlns=\"http://schemas.microsoft.com/powershell/2004/04\">\
                   <S S=\"Error\">open_url : Не удалось открыть &lt;url&gt;</S>\
                   <S S=\"Error\">_x000D__x000A_At line:1 char:1</S>\
                   <S S=\"Error\">+ open_url 'https://example.com'</S>\
                   <S S=\"Error\">+ ~~~~~~~~</S>\
                   <S S=\"Error\">    + CategoryInfo          : ObjectNotFound</S></Objs>";
        let cleaned = strip_clixml(raw);
        assert!(!cleaned.contains("CLIXML"));
        assert!(!cleaned.contains("<Objs"));
        assert!(!cleaned.contains("_x000D_"));
        assert!(cleaned.contains("open_url : Не удалось открыть <url>"));
        assert!(cleaned.contains("\nAt line:1 char:1"));

        assert_eq!(strip_clixml("обычная ошибка"), "обычная ошибка");
        assert_eq!(
            strip_clixml("#< CLIXML\r\n<Objs Version=\"1.1\"></Objs>"),
            ""
        );
    }

    #[test]
    fn encodes_powershell_encoded_command() {
        let script = "Write-Output 'Привет, JARVIS'";
        let encoded = encode_powershell_command(script);
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .unwrap();
        assert_eq!(bytes.len() % 2, 0);
        let utf16 = bytes
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect::<Vec<_>>();
        assert_eq!(String::from_utf16(&utf16).unwrap(), script);
    }

    #[test]
    fn resolves_transliterated_playlist_names() {
        let known = vec![
            "Sample Mix".to_string(),
            "Road Trip".to_string(),
            "Local Mix".to_string(),
        ];
        assert_eq!(
            resolve_playlist_name_from("Sample Mix", &known).as_deref(),
            Some("Sample Mix")
        );
        assert_eq!(
            resolve_playlist_name_from("роуд трип", &known).as_deref(),
            Some("Road Trip")
        );
        assert_eq!(resolve_playlist_name_from("неизвестный", &known), None);
    }

    #[test]
    fn parses_playlist_hints_from_user_context() {
        let text = "Мои плейлисты: Sample Mix, Road Trip\nЛокальный плейлист — Local Mix";
        let hints = playlist_hints_from_context(text);
        assert!(hints.contains(&"Sample Mix".to_string()));
        assert!(hints.contains(&"Road Trip".to_string()));
        assert!(hints.contains(&"Local Mix".to_string()));
    }

    #[test]
    fn schema_exposes_pc_map_and_window_actions() {
        let schema = super::schema();
        let tools = schema.as_array().unwrap();
        let find = |name: &str| {
            tools
                .iter()
                .find(|tool| tool["function"]["name"] == name)
                .unwrap_or_else(|| panic!("missing tool {name}"))
        };
        let window = find("window_control");
        let actions = window["function"]["parameters"]["properties"]["action"]["enum"]
            .as_array()
            .unwrap();
        for action in [
            "minimize_all",
            "list_monitors",
            "move_to_monitor",
            "tile",
            "snap",
        ] {
            assert!(
                actions.iter().any(|value| value.as_str() == Some(action)),
                "{action}"
            );
        }
        let pc_map = find("pc_map");
        let scopes = pc_map["function"]["parameters"]["properties"]["scope"]["enum"]
            .as_array()
            .unwrap();
        for scope in [
            "overview", "windows", "monitors", "apps", "folders", "macros",
        ] {
            assert!(
                scopes.iter().any(|value| value.as_str() == Some(scope)),
                "{scope}"
            );
        }
        let actions = pc_map["function"]["parameters"]["properties"]["action"]["enum"]
            .as_array()
            .unwrap();
        assert!(actions.iter().any(|value| value.as_str() == Some("rescan")));
        let layouts = window["function"]["parameters"]["properties"]["layout"]["enum"]
            .as_array()
            .unwrap();
        for layout in ["full", "left_half", "right_half", "top_right"] {
            assert!(
                layouts.iter().any(|value| value.as_str() == Some(layout)),
                "{layout}"
            );
        }
        let shell = find("run_command")["function"]["parameters"]["properties"]["shell"]["enum"]
            .as_array()
            .unwrap();
        assert!(
            shell
                .iter()
                .any(|value| value.as_str() == Some("powershell"))
                && shell.iter().any(|value| value.as_str() == Some("cmd"))
        );
    }

    #[test]
    fn strips_scripts_styles_and_tags() {
        let html = "<html><head><title>T</title><style>.x { color: red }</style>\
                    <script>alert('x')</script></head><body>\
                    <h1>Заголовок</h1><p>Текст &amp; ещё <b>жирный</b>.</p></body></html>";
        let text = html_to_text(html);
        assert!(text.contains("Заголовок"));
        assert!(text.contains("Текст & ещё жирный"));
        assert!(!text.contains("alert"));
        assert!(!text.contains("color: red"));
        assert!(!text.contains('<'));
    }

    #[test]
    fn validates_http_urls() {
        assert!(validate_http_url("https://example.com/a?b=1").is_ok());
        assert!(validate_http_url("http://localhost:11434").is_ok());
        assert!(validate_http_url("ftp://example.com").is_err());
        assert!(validate_http_url("file:///C:/x").is_err());
        assert!(validate_http_url("javascript:alert(1)").is_err());
        assert!(validate_http_url("not a url").is_err());
    }

    #[test]
    fn classifies_url_probe_statuses_for_every_site() {
        assert!(classify_url_check_status(200).unwrap().is_none());
        assert!(classify_url_check_status(301).unwrap().is_none());
        assert!(classify_url_check_status(404).unwrap_err().contains("404"));
        assert!(classify_url_check_status(410).unwrap_err().contains("410"));
        assert!(classify_url_check_status(503).unwrap_err().contains("503"));
        assert!(
            classify_url_check_status(403)
                .unwrap()
                .unwrap()
                .contains("403")
        );
        assert!(
            classify_url_check_status(429)
                .unwrap()
                .unwrap()
                .contains("429")
        );
    }

    #[tokio::test]
    async fn url_probe_checks_actual_http_status_for_any_host() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            for _ in 0..4 {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut buffer = [0u8; 2048];
                let read = socket.read(&mut buffer).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&buffer[..read]);
                let status = if request.starts_with("GET /missing ") {
                    "404 Not Found"
                } else if request.starts_with("GET /forbidden ") {
                    "403 Forbidden"
                } else if request.starts_with("GET /down ") {
                    "503 Service Unavailable"
                } else {
                    "200 OK"
                };
                let response =
                    format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                let _ = socket.write_all(response.as_bytes()).await;
            }
        });
        let client = reqwest::Client::new();
        let probe = |path: &str| {
            let url = reqwest::Url::parse(&format!("http://{addr}{path}")).unwrap();
            let client = client.clone();
            async move { verify_url_before_open(&client, &url).await }
        };

        assert!(probe("/ok").await.unwrap().is_none());
        assert!(
            probe("/missing")
                .await
                .unwrap_err()
                .to_string()
                .contains("404")
        );
        assert!(probe("/forbidden").await.unwrap().unwrap().contains("403"));
        assert!(
            probe("/down")
                .await
                .unwrap_err()
                .to_string()
                .contains("503")
        );
        server.await.unwrap();
    }

    #[test]
    fn schema_includes_pc_control_tools() {
        let schema = super::schema();
        let names: Vec<&str> = schema
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|tool| tool["function"]["name"].as_str())
            .collect();
        for name in ["open_app", "window_control", "clipboard", "system_info"] {
            assert!(names.contains(&name), "missing tool schema: {name}");
        }
    }

    #[test]
    fn play_set_collects_multiple_artists_from_array_or_joined_string() {
        assert_eq!(
            split_artist_names("Artist One и Artist Two"),
            vec!["Artist One", "Artist Two"]
        );
        assert_eq!(
            split_artist_names("Artist One, Artist Two & Artist Three"),
            vec!["Artist One", "Artist Two", "Artist Three"]
        );

        let args = json!({
            "brief": "микс",
            "mode": "artist",
            "artists": ["Artist One", "Artist Two", "artist one"],
            "candidates": ["Artist Three - Track Title"],
        });
        assert_eq!(
            play_set_artists(&args),
            vec!["Artist One".to_string(), "Artist Two".to_string()]
        );

        let single = json!({"brief": "сет", "artist": "Artist One и Artist Two"});
        assert_eq!(
            play_set_artists(&single),
            vec!["Artist One".to_string(), "Artist Two".to_string()]
        );
    }

    #[test]
    fn play_set_schema_documents_artists_array() {
        let schema = super::schema();
        let tool = schema
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["function"]["name"] == "play_set")
            .expect("play_set schema");
        assert!(tool["function"]["parameters"]["properties"]["artists"].is_object());
    }
}
