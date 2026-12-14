//! Windows keyboard and mouse injection for local control commands.
//!
//! The public functions are async and do the actual `SendInput` work on a
//! blocking thread. All key names and browser/YouTube actions are mapped to a
//! small, explicit vocabulary so the model cannot inject arbitrary scan codes.

use std::time::Duration;

use anyhow::{Result, bail};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS, KEYBDINPUT,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, MOUSE_EVENT_FLAGS,
    MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP,
    MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL, MOUSEINPUT, SendInput,
    VIRTUAL_KEY, VK_APPS, VK_BACK, VK_CAPITAL, VK_CONTROL, VK_DECIMAL, VK_DELETE, VK_DIVIDE,
    VK_DOWN, VK_END, VK_ESCAPE, VK_F1, VK_HOME, VK_INSERT, VK_LEFT, VK_LWIN, VK_MENU, VK_MULTIPLY,
    VK_NEXT, VK_NUMLOCK, VK_OEM_1, VK_OEM_2, VK_OEM_3, VK_OEM_4, VK_OEM_5, VK_OEM_6, VK_OEM_7,
    VK_OEM_102, VK_OEM_COMMA, VK_OEM_MINUS, VK_OEM_PERIOD, VK_OEM_PLUS, VK_PAUSE, VK_PRIOR,
    VK_RETURN, VK_RIGHT, VK_SCROLL, VK_SHIFT, VK_SNAPSHOT, VK_SPACE, VK_TAB, VK_UP,
};

const MAX_TEXT_CHARS: usize = 4_000;
const MAX_PRESS_COUNT: u32 = 50;
const WHEEL_DELTA: i32 = 120;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct KeyPress {
    vk: VIRTUAL_KEY,
    extended: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Hotkey {
    modifiers: Vec<VIRTUAL_KEY>,
    key: KeyPress,
}

fn is_extended(vk: VIRTUAL_KEY) -> bool {
    matches!(
        vk.0,
        0x21..=0x28 // page up/down, end, home, arrows
            | 0x2C // print screen
            | 0x2D | 0x2E // insert, delete
            | 0x5B..=0x5D // left/right win, apps
            | 0x6F // numpad divide
            | 0x90 | 0x91 // num lock, scroll lock
    )
}

fn parse_key(raw: &str) -> Option<KeyPress> {
    let name = raw.trim().to_lowercase().replace([' ', '_', '-'], "");
    if name.is_empty() {
        return None;
    }

    // Single letters and digits map directly to their virtual-key code.
    if name.chars().count() == 1 {
        let ch = name.chars().next()?;
        if ch.is_ascii_alphanumeric() {
            return Some(KeyPress {
                vk: VIRTUAL_KEY(ch.to_ascii_uppercase() as u16),
                extended: false,
            });
        }
    }

    let vk = match name.as_str() {
        "enter" | "return" | "энтер" | "ввод" => VK_RETURN,
        "tab" | "таб" => VK_TAB,
        "esc" | "escape" | "эскейп" | "выход" => VK_ESCAPE,
        "space" | "spacebar" | "пробел" => VK_SPACE,
        "backspace" | "bksp" | "бэкспейс" => VK_BACK,
        "delete" | "del" | "удалить" => VK_DELETE,
        "insert" | "ins" | "вставить" => VK_INSERT,
        "home" | "начало" => VK_HOME,
        "end" | "конец" => VK_END,
        "pageup" | "pgup" | "prior" => VK_PRIOR,
        "pagedown" | "pgdn" | "next" => VK_NEXT,
        "left" | "arrowleft" | "влево" => VK_LEFT,
        "right" | "arrowright" | "вправо" => VK_RIGHT,
        "up" | "arrowup" | "вверх" => VK_UP,
        "down" | "arrowdown" | "вниз" => VK_DOWN,
        "printscreen" | "prtsc" | "prtscr" => VK_SNAPSHOT,
        "pause" | "break" | "пауза" => VK_PAUSE,
        "capslock" | "caps" => VK_CAPITAL,
        "numlock" | "num" => VK_NUMLOCK,
        "scrolllock" | "scroll" => VK_SCROLL,
        "apps" | "menu" | "контекст" => VK_APPS,
        "multiply" | "умножить" => VK_MULTIPLY,
        "plus" | "плюс" => VK_OEM_PLUS,
        "minus" | "минус" => VK_OEM_MINUS,
        "decimal" => VK_DECIMAL,
        "divide" => VK_DIVIDE,
        "slash" | "слэш" => VK_OEM_2,
        "semicolon" | "точкасзапятой" => VK_OEM_1,
        "equals" | "equal" => VK_OEM_PLUS,
        "comma" | "запятая" => VK_OEM_COMMA,
        "period" | "dot" | "точка" => VK_OEM_PERIOD,
        "backslash" | "обратныйслэш" => VK_OEM_5,
        "backtick" | "grave" | "тильда" => VK_OEM_3,
        "leftbracket" | "lbracket" => VK_OEM_4,
        "rightbracket" | "rbracket" => VK_OEM_6,
        "quote" | "apostrophe" => VK_OEM_7,
        "oem102" => VK_OEM_102,
        _ => {
            let digits = name.strip_prefix('f')?;
            let number = digits.parse::<u16>().ok()?;
            if (1..=24).contains(&number) {
                VIRTUAL_KEY(VK_F1.0 + number - 1)
            } else {
                return None;
            }
        }
    };

    Some(KeyPress {
        vk,
        extended: is_extended(vk),
    })
}

fn parse_modifier(raw: &str) -> Option<VIRTUAL_KEY> {
    match raw.trim().to_lowercase().as_str() {
        "ctrl" | "control" | "контрол" | "контроль" => Some(VK_CONTROL),
        "alt" | "альт" => Some(VK_MENU),
        "shift" | "шифт" => Some(VK_SHIFT),
        "win" | "windows" | "super" | "meta" | "вин" => Some(VK_LWIN),
        _ => None,
    }
}

/// Parse `ctrl+shift+t`, `alt+left`, `win+d`, `f5` and similar combos.
fn parse_hotkey(spec: &str) -> Result<Hotkey> {
    let spec = spec.trim();
    if spec.is_empty() {
        bail!("пустая комбинация клавиш");
    }

    let parts: Vec<&str> = spec
        .split('+')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    if parts.is_empty() {
        bail!("пустая комбинация клавиш");
    }

    let mut modifiers = Vec::new();
    let mut key = None;
    for part in parts {
        if let Some(modifier) = parse_modifier(part) {
            if !modifiers.contains(&modifier) {
                modifiers.push(modifier);
            }
        } else if key.is_none() {
            key = parse_key(part);
            if key.is_none() {
                bail!("неизвестная клавиша: {part}");
            }
        } else {
            bail!("в комбинации должна быть одна клавиша: {spec}");
        }
    }

    if modifiers.len() > 4 {
        bail!("слишком много модификаторов: {spec}");
    }
    let key = key.ok_or_else(|| anyhow::anyhow!("в комбинации нет клавиши: {spec}"))?;
    Ok(Hotkey { modifiers, key })
}

fn keyboard_input(vk: VIRTUAL_KEY, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn unicode_input(unit: u16, up: bool) -> INPUT {
    let mut flags = KEYEVENTF_UNICODE;
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(0),
                wScan: unit,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn mouse_input(flags: MOUSE_EVENT_FLAGS, data: u32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: data,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn send_inputs(inputs: &[INPUT]) -> Result<()> {
    if inputs.is_empty() {
        return Ok(());
    }
    let sent = unsafe { SendInput(inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent != inputs.len() as u32 {
        bail!(
            "Windows не приняла ввод (отправлено {sent} из {}) — возможно, активное окно запущено от администратора",
            inputs.len()
        );
    }
    Ok(())
}

fn key_events(key: KeyPress, down: bool) -> Vec<INPUT> {
    let mut flags = if down {
        KEYBD_EVENT_FLAGS(0)
    } else {
        KEYEVENTF_KEYUP
    };
    if key.extended {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    vec![keyboard_input(key.vk, flags)]
}

fn push_hotkey(inputs: &mut Vec<INPUT>, hotkey: &Hotkey) {
    for modifier in &hotkey.modifiers {
        let key = KeyPress {
            vk: *modifier,
            extended: is_extended(*modifier),
        };
        inputs.extend(key_events(key, true));
    }
    inputs.extend(key_events(hotkey.key, true));
    inputs.extend(key_events(hotkey.key, false));
    for modifier in hotkey.modifiers.iter().rev() {
        let key = KeyPress {
            vk: *modifier,
            extended: is_extended(*modifier),
        };
        inputs.extend(key_events(key, false));
    }
}

fn send_hotkey_blocking(hotkey: Hotkey) -> Result<()> {
    let mut inputs = Vec::new();
    push_hotkey(&mut inputs, &hotkey);
    send_inputs(&inputs)
}

fn is_forbidden_hotkey(hotkey: &Hotkey) -> bool {
    // Win+R would bypass the run_command block list and let injected text
    // execute arbitrary shell commands.
    hotkey.modifiers.contains(&VK_LWIN) && hotkey.key.vk == VIRTUAL_KEY(b'R' as u16)
}

/// Send a key combination to the foreground window.
pub async fn hotkey(spec: &str) -> Result<String> {
    let parsed = parse_hotkey(spec)?;
    if is_forbidden_hotkey(&parsed) {
        bail!("win+r заблокирован: используй run_command, чтобы выполнить команду осознанно");
    }
    let label = spec.trim().to_lowercase();
    tokio::task::spawn_blocking(move || send_hotkey_blocking(parsed))
        .await
        .map_err(|err| anyhow::anyhow!("ввод с клавиатуры: {err}"))??;
    Ok(format!("Нажал {label}."))
}

/// Type Unicode text into the foreground window. Newlines and tabs are sent
/// as real Enter/Tab key presses so editors handle them consistently.
pub async fn type_text(text: &str) -> Result<String> {
    let text = text.replace('\r', "");
    if text.trim().is_empty() {
        bail!("пустой текст");
    }
    let count = text.chars().count();
    if count > MAX_TEXT_CHARS {
        bail!("слишком длинный текст: {count} символов (максимум {MAX_TEXT_CHARS})");
    }

    let typed = count;
    tokio::task::spawn_blocking(move || {
        let mut inputs = Vec::new();
        for ch in text.chars() {
            match ch {
                '\n' => {
                    inputs.extend(key_events(
                        KeyPress {
                            vk: VK_RETURN,
                            extended: false,
                        },
                        true,
                    ));
                    inputs.extend(key_events(
                        KeyPress {
                            vk: VK_RETURN,
                            extended: false,
                        },
                        false,
                    ));
                }
                '\t' => {
                    inputs.extend(key_events(
                        KeyPress {
                            vk: VK_TAB,
                            extended: false,
                        },
                        true,
                    ));
                    inputs.extend(key_events(
                        KeyPress {
                            vk: VK_TAB,
                            extended: false,
                        },
                        false,
                    ));
                }
                other => {
                    let mut buffer = [0u16; 2];
                    for unit in other.encode_utf16(&mut buffer) {
                        inputs.push(unicode_input(*unit, false));
                        inputs.push(unicode_input(*unit, true));
                    }
                }
            }
        }
        // Keep each SendInput call small: long text can overflow the input
        // queue in slower applications.
        for chunk in inputs.chunks(128) {
            send_inputs(chunk)?;
            std::thread::sleep(Duration::from_millis(2));
        }
        Ok::<(), anyhow::Error>(())
    })
    .await
    .map_err(|err| anyhow::anyhow!("ввод текста: {err}"))??;

    Ok(format!("Напечатал {typed} символов."))
}

/// Press a single key (with optional repeat count) in the foreground window.
pub async fn press(key: &str, count: u32) -> Result<String> {
    let key = parse_key(key).ok_or_else(|| anyhow::anyhow!("неизвестная клавиша: {key}"))?;
    let count = count.clamp(1, MAX_PRESS_COUNT);
    tokio::task::spawn_blocking(move || {
        let mut inputs = Vec::new();
        for _ in 0..count {
            inputs.extend(key_events(key, true));
            inputs.extend(key_events(key, false));
        }
        send_inputs(&inputs)
    })
    .await
    .map_err(|err| anyhow::anyhow!("нажатие клавиши: {err}"))??;
    if count == 1 {
        Ok("Нажал клавишу.".to_string())
    } else {
        Ok(format!("Нажал клавишу {count} раз(а)."))
    }
}

async fn click_button(button: &str, count: u32) -> Result<String> {
    let count = count.clamp(1, 3);
    let (down, up) = match button.trim().to_lowercase().as_str() {
        "right" => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
        "middle" => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
        _ => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
    };

    let label = match button.trim().to_lowercase().as_str() {
        "right" => "правой кнопкой",
        "middle" => "средней кнопкой",
        _ => "левой кнопкой",
    }
    .to_string();

    tokio::task::spawn_blocking(move || {
        let mut inputs = Vec::new();
        for _ in 0..count {
            inputs.push(mouse_input(down, 0));
            inputs.push(mouse_input(up, 0));
        }
        send_inputs(&inputs)
    })
    .await
    .map_err(|err| anyhow::anyhow!("клик мышью: {err}"))??;
    Ok(format!("Кликнул {label} {count} раз(а)."))
}

pub async fn click(button: &str, count: u32) -> Result<String> {
    click_button(button, count).await
}

/// Scroll the foreground window. Positive is up, negative is down.
pub async fn scroll(amount: i32) -> Result<String> {
    let amount = amount.clamp(-20, 20);
    tokio::task::spawn_blocking(move || {
        let data = (amount * WHEEL_DELTA) as u32;
        send_inputs(&[mouse_input(MOUSEEVENTF_WHEEL, data)])
    })
    .await
    .map_err(|err| anyhow::anyhow!("прокрутка: {err}"))??;
    Ok(format!("Прокрутил на {amount}."))
}

fn browser_hotkey(name: &str) -> Option<&'static str> {
    match name.trim().to_lowercase().as_str() {
        "new_tab" => Some("ctrl+t"),
        "close_tab" => Some("ctrl+w"),
        "reopen_tab" => Some("ctrl+shift+t"),
        "next_tab" => Some("ctrl+tab"),
        "prev_tab" => Some("ctrl+shift+tab"),
        "refresh" => Some("f5"),
        "back" => Some("alt+left"),
        "forward" => Some("alt+right"),
        "find" => Some("ctrl+f"),
        "address_bar" => Some("ctrl+l"),
        "zoom_in" => Some("ctrl+plus"),
        "zoom_out" => Some("ctrl+minus"),
        "zoom_reset" => Some("ctrl+0"),
        _ => None,
    }
}

fn youtube_hotkey(name: &str) -> Option<&'static str> {
    match name.trim().to_lowercase().as_str() {
        "play_pause" => Some("k"),
        "seek_forward" => Some("l"),
        "seek_backward" => Some("j"),
        "seek_start" => Some("0"),
        "seek_middle" => Some("5"),
        "seek_end" => Some("end"),
        "next_video" => Some("shift+n"),
        "prev_video" => Some("shift+p"),
        "fullscreen" => Some("f"),
        "subtitles" => Some("c"),
        "miniplayer" => Some("i"),
        "mute" => Some("m"),
        "volume_up" => Some("up"),
        "volume_down" => Some("down"),
        _ => None,
    }
}

/// Standard browser actions. The browser window must be focused first.
pub async fn browser(name: &str) -> Result<String> {
    let spec = browser_hotkey(name)
        .ok_or_else(|| anyhow::anyhow!("неизвестное действие браузера: {name}"))?;
    hotkey(spec).await?;
    Ok(format!("Браузер: {name}."))
}

/// YouTube player shortcuts. The video page must be focused first.
pub async fn youtube(name: &str) -> Result<String> {
    let spec = youtube_hotkey(name)
        .ok_or_else(|| anyhow::anyhow!("неизвестное действие YouTube: {name}"))?;
    hotkey(spec).await?;
    Ok(format!("YouTube: {name}."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_modifier_combinations() {
        let hotkey = parse_hotkey("ctrl+shift+t").unwrap();
        assert_eq!(hotkey.modifiers, vec![VK_CONTROL, VK_SHIFT]);
        assert_eq!(hotkey.key.vk, VIRTUAL_KEY(b'T' as u16));
        assert!(!hotkey.key.extended);

        let hotkey = parse_hotkey("alt+left").unwrap();
        assert_eq!(hotkey.key.vk, VK_LEFT);
        assert!(hotkey.key.extended);

        let hotkey = parse_hotkey("win+d").unwrap();
        assert_eq!(hotkey.modifiers, vec![VK_LWIN]);

        assert!(parse_hotkey("ctrl+plus").is_ok());
        assert!(parse_hotkey("ctrl+minus").is_ok());
        assert!(parse_hotkey("ctrl+0").is_ok());
    }

    #[test]
    fn parses_function_keys_and_aliases() {
        assert_eq!(parse_key("f5").unwrap().vk, VIRTUAL_KEY(0x74));
        assert_eq!(parse_key("f24").unwrap().vk, VIRTUAL_KEY(VK_F1.0 + 23));
        assert_eq!(parse_key("энтер").unwrap().vk, VK_RETURN);
        assert_eq!(parse_key("пробел").unwrap().vk, VK_SPACE);
        assert_eq!(parse_key("плюс").unwrap().vk, VK_OEM_PLUS);
        assert!(parse_key("hyper").is_none());
        assert!(parse_key("f25").is_none());
    }

    #[test]
    fn rejects_invalid_combinations() {
        assert!(parse_hotkey("").is_err());
        assert!(parse_hotkey("ctrl+").is_err());
        assert!(parse_hotkey("ctrl+alt+shift+win+k").is_ok());
        assert!(parse_hotkey("ctrl+k+j").is_err());
        assert!(parse_hotkey("hyper+k").is_err());
    }

    #[test]
    fn blocks_run_dialog_hotkey() {
        assert!(is_forbidden_hotkey(&parse_hotkey("win+r").unwrap()));
        assert!(!is_forbidden_hotkey(&parse_hotkey("win+d").unwrap()));
        assert!(!is_forbidden_hotkey(&parse_hotkey("ctrl+r").unwrap()));
    }

    #[test]
    fn maps_browser_and_youtube_actions() {
        assert_eq!(browser_hotkey("next_tab"), Some("ctrl+tab"));
        assert_eq!(browser_hotkey("zoom_in"), Some("ctrl+plus"));
        assert_eq!(youtube_hotkey("next_video"), Some("shift+n"));
        assert_eq!(youtube_hotkey("fullscreen"), Some("f"));
        assert!(browser_hotkey("unknown").is_none());
        assert!(youtube_hotkey("unknown").is_none());
    }
}
