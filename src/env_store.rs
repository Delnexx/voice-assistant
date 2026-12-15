//! Minimal read/update helper for the local `.env` file.
//!
//! The settings UI uses this to persist integration credentials such as
//! `SPOTIFY_CLIENT_ID` without rewriting unrelated lines, comments, or the
//! file's line endings.

use std::path::Path;

use anyhow::{Context, Result, bail};

/// Read the last active value for `key` from a `.env` file.
pub fn get(path: &Path, key: &str) -> Option<String> {
    let raw = std::fs::read_to_string(path).ok()?;
    raw.lines()
        .rev()
        .filter_map(parse_assignment)
        .find(|(line_key, _)| *line_key == key)
        .map(|(_, value)| value)
}

/// Update or remove keys in a `.env` file while preserving all other lines.
///
/// `Some(value)` inserts or replaces the key (duplicates are collapsed into a
/// single line); `None` removes every active line for that key. The file is
/// written atomically and keeps its existing CRLF/LF style.
pub fn set_values(path: &Path, updates: &[(&str, Option<&str>)]) -> Result<()> {
    for (key, value) in updates {
        validate_key(key)?;
        if let Some(value) = value {
            validate_value(key, value)?;
        }
    }

    let raw = if path.exists() {
        std::fs::read_to_string(path)
            .with_context(|| format!("не удалось прочитать {}", path.display()))?
    } else {
        String::new()
    };
    let eol = if raw.contains("\r\n") { "\r\n" } else { "\n" };
    let mut lines: Vec<String> = raw.lines().map(str::to_string).collect();

    for (key, value) in updates {
        let mut replaced = false;
        let mut next = Vec::with_capacity(lines.len() + 1);
        for line in lines {
            let is_target = parse_assignment(&line)
                .map(|(line_key, _)| line_key == *key)
                .unwrap_or(false);
            if !is_target {
                next.push(line);
                continue;
            }
            if replaced {
                // Collapse duplicate active assignments.
                continue;
            }
            replaced = true;
            if let Some(value) = value {
                next.push(format!("{key}={}", format_value(value)));
            }
        }
        if !replaced && let Some(value) = value {
            next.push(format!("{key}={}", format_value(value)));
        }
        lines = next;
    }

    let mut output = lines.join(eol);
    if !output.is_empty() {
        output.push_str(eol);
    }
    write_atomic(path, output.as_bytes())
        .with_context(|| format!("не удалось записать {}", path.display()))
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("не удалось создать {}", parent.display()))?;
    }
    let temp = path.with_extension("env.tmp");
    std::fs::write(&temp, bytes)
        .with_context(|| format!("не удалось записать {}", temp.display()))?;
    if path.exists() {
        std::fs::remove_file(path)
            .with_context(|| format!("не удалось заменить {}", path.display()))?;
    }
    std::fs::rename(&temp, path).with_context(|| format!("не удалось сохранить {}", path.display()))
}

fn parse_assignment(line: &str) -> Option<(&str, String)> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let trimmed = trimmed
        .strip_prefix("export ")
        .map(str::trim_start)
        .unwrap_or(trimmed);
    let (key, value) = trimmed.split_once('=')?;
    let key = key.trim();
    if !is_valid_key(key) {
        return None;
    }
    Some((key, unquote(value.trim())))
}

fn unquote(value: &str) -> String {
    if value.len() >= 2 && value.starts_with('"') && value.ends_with('"') {
        let inner = &value[1..value.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                match chars.next() {
                    Some('n') => out.push('\n'),
                    Some('r') => out.push('\r'),
                    Some(other) => out.push(other),
                    None => out.push('\\'),
                }
            } else {
                out.push(ch);
            }
        }
        out
    } else if value.len() >= 2 && value.starts_with('\'') && value.ends_with('\'') {
        value[1..value.len() - 1].to_string()
    } else {
        value.to_string()
    }
}

fn format_value(value: &str) -> String {
    if value.is_empty() {
        return String::new();
    }
    let safe = value.chars().all(|ch| {
        ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | ':' | '/' | '@' | '+')
    });
    if safe {
        value.to_string()
    } else {
        let escaped = value
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n")
            .replace('\r', "\\r");
        format!("\"{escaped}\"")
    }
}

fn validate_key(key: &str) -> Result<()> {
    if !is_valid_key(key) {
        bail!("некорректное имя переменной .env: {key}");
    }
    Ok(())
}

fn validate_value(key: &str, value: &str) -> Result<()> {
    if value
        .chars()
        .any(|ch| ch == '\0' || ch == '\n' || ch == '\r')
    {
        bail!("значение {key} содержит недопустимые символы");
    }
    Ok(())
}

fn is_valid_key(key: &str) -> bool {
    let mut chars = key.chars();
    matches!(chars.next(), Some(ch) if ch.is_ascii_alphabetic() || ch == '_')
        && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_env(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "jarvis-env-store-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or_default()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join(".env")
    }

    #[test]
    fn updates_existing_key_and_preserves_comments_and_crlf() {
        let path = temp_env("update");
        std::fs::write(
            &path,
            "# comment\r\nOPENCODE_API_KEY=test\r\nSPOTIFY_CLIENT_ID=old\r\n# tail\r\n",
        )
        .unwrap();

        set_values(&path, &[("SPOTIFY_CLIENT_ID", Some("new-id"))]).unwrap();

        let raw = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            raw,
            "# comment\r\nOPENCODE_API_KEY=test\r\nSPOTIFY_CLIENT_ID=new-id\r\n# tail\r\n"
        );
        assert_eq!(get(&path, "SPOTIFY_CLIENT_ID").as_deref(), Some("new-id"));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn appends_missing_key_and_collapses_duplicates() {
        let path = temp_env("append");
        std::fs::write(
            &path,
            "A=1\nSPOTIFY_CLIENT_ID=one\nexport SPOTIFY_CLIENT_ID=two\n",
        )
        .unwrap();

        set_values(
            &path,
            &[("SPOTIFY_CLIENT_ID", Some("three")), ("B", Some("2"))],
        )
        .unwrap();

        let raw = std::fs::read_to_string(&path).unwrap();
        assert_eq!(raw, "A=1\nSPOTIFY_CLIENT_ID=three\nB=2\n");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn quotes_values_when_needed_and_removes_keys() {
        let path = temp_env("remove");
        set_values(&path, &[("SPOTIFY_MARKET", Some("US"))]).unwrap();
        assert_eq!(get(&path, "SPOTIFY_MARKET").as_deref(), Some("US"));

        set_values(&path, &[("SPOTIFY_MARKET", Some("hello world"))]).unwrap();
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains("SPOTIFY_MARKET=\"hello world\"")
        );
        assert_eq!(get(&path, "SPOTIFY_MARKET").as_deref(), Some("hello world"));

        set_values(&path, &[("SPOTIFY_MARKET", None)]).unwrap();
        assert_eq!(get(&path, "SPOTIFY_MARKET"), None);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn rejects_invalid_keys() {
        let path = temp_env("invalid");
        assert!(set_values(&path, &[("BAD KEY", Some("value"))]).is_err());
        assert!(set_values(&path, &[("BAD\nKEY", Some("value"))]).is_err());
        assert!(set_values(&path, &[("BAD_VALUE", Some("line\nbreak"))]).is_err());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
