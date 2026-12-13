//! Local API-key storage encrypted with Windows DPAPI.
//!
//! The file lives next to `JARVIS_DB_PATH` (`data/secrets.dat` by default).
//! Values entered in the desktop settings take precedence over `.env` values,
//! and are only readable by the current Windows user.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

#[cfg(windows)]
use windows_sys::Win32::Foundation::LocalFree;
#[cfg(windows)]
use windows_sys::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};

const STORE_FILE: &str = "secrets.dat";

pub const TAVILY_API_KEY: &str = "TAVILY_API_KEY";
pub const BRIGHTDATA_API_KEY: &str = "BRIGHTDATA_API_KEY";
pub const OPENCODE_API_KEY: &str = "LLM_OPENCODE_API_KEY";
pub const OPENAI_API_KEY: &str = "OPENAI_API_KEY";
pub const OPENROUTER_API_KEY: &str = "OPENROUTER_API_KEY";
pub const GROQ_API_KEY: &str = "GROQ_API_KEY";
pub const DEEPSEEK_API_KEY: &str = "DEEPSEEK_API_KEY";
pub const GEMINI_API_KEY: &str = "GEMINI_API_KEY";
pub const ANTHROPIC_API_KEY: &str = "ANTHROPIC_API_KEY";
pub const ELEVENLABS_API_KEY: &str = "ELEVENLABS_API_KEY";
pub const CUSTOM_LLM_API_KEY: &str = "CUSTOM_LLM_API_KEY";
pub const CUSTOM_STT_API_KEY: &str = "CUSTOM_STT_API_KEY";
pub const CUSTOM_TTS_API_KEY: &str = "CUSTOM_TTS_API_KEY";

/// Every key the desktop API-key tab can read or write. The values are the
/// DPAPI store names; plaintext never leaves this process.
pub const PROVIDER_KEYS: &[(&str, &str)] = &[
    ("opencode", OPENCODE_API_KEY),
    ("openai", OPENAI_API_KEY),
    ("openrouter", OPENROUTER_API_KEY),
    ("groq", GROQ_API_KEY),
    ("deepseek", DEEPSEEK_API_KEY),
    ("gemini", GEMINI_API_KEY),
    ("anthropic", ANTHROPIC_API_KEY),
    ("elevenlabs", ELEVENLABS_API_KEY),
    ("custom", CUSTOM_LLM_API_KEY),
    ("custom_stt", CUSTOM_STT_API_KEY),
    ("custom_tts", CUSTOM_TTS_API_KEY),
    ("tavily", TAVILY_API_KEY),
    ("brightdata", BRIGHTDATA_API_KEY),
];

pub fn store_path(db_path: &Path) -> PathBuf {
    db_path.with_file_name(STORE_FILE)
}

pub fn get(db_path: &Path, name: &str) -> Option<String> {
    read_map(db_path)
        .remove(name)
        .filter(|value| !value.trim().is_empty())
}

pub fn set(db_path: &Path, name: &str, value: Option<&str>) -> Result<()> {
    let mut map = read_map(db_path);
    match value.map(str::trim).filter(|value| !value.is_empty()) {
        Some(value) => {
            if value.len() > 4096 {
                anyhow::bail!("API key is too long");
            }
            if value.chars().any(char::is_whitespace) {
                anyhow::bail!("API key must not contain whitespace");
            }
            map.insert(name.to_string(), value.to_string());
        }
        None => {
            map.remove(name);
        }
    }

    let path = store_path(db_path);
    if map.is_empty() {
        if path.exists() {
            std::fs::remove_file(&path)
                .with_context(|| format!("failed to remove {}", path.display()))?;
        }
        return Ok(());
    }

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }

    let plain = serde_json::to_vec(&map).context("failed to serialize API keys")?;
    let encrypted = protect(&plain)?;
    let temp = path.with_extension("tmp");
    std::fs::write(&temp, encrypted)
        .with_context(|| format!("failed to write {}", temp.display()))?;
    if path.exists() {
        std::fs::remove_file(&path)
            .with_context(|| format!("failed to replace {}", path.display()))?;
    }
    std::fs::rename(&temp, &path).with_context(|| format!("failed to store {}", path.display()))?;
    Ok(())
}

fn read_map(db_path: &Path) -> BTreeMap<String, String> {
    let path = store_path(db_path);
    let Ok(bytes) = std::fs::read(&path) else {
        return BTreeMap::new();
    };
    if bytes.is_empty() {
        return BTreeMap::new();
    }
    match unprotect(&bytes).and_then(|plain| {
        serde_json::from_slice::<BTreeMap<String, String>>(&plain)
            .context("failed to parse API key store")
    }) {
        Ok(map) => map,
        Err(err) => {
            eprintln!("secrets: {}: {err:#}", path.display());
            BTreeMap::new()
        }
    }
}

#[cfg(windows)]
fn protect(data: &[u8]) -> Result<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    let ok = unsafe {
        CryptProtectData(
            &input,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    };
    if ok == 0 {
        anyhow::bail!(
            "CryptProtectData failed: {}",
            std::io::Error::last_os_error()
        );
    }
    let encrypted = blob_bytes(&output);
    free_blob(&output);
    Ok(encrypted)
}

#[cfg(not(windows))]
fn protect(_: &[u8]) -> Result<Vec<u8>> {
    anyhow::bail!("Windows DPAPI is required to store API keys")
}

#[cfg(windows)]
fn unprotect(data: &[u8]) -> Result<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    let ok = unsafe {
        CryptUnprotectData(
            &input,
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    };
    if ok == 0 {
        anyhow::bail!(
            "CryptUnprotectData failed: {}",
            std::io::Error::last_os_error()
        );
    }
    let plain = blob_bytes(&output);
    free_blob(&output);
    Ok(plain)
}

#[cfg(not(windows))]
fn unprotect(_: &[u8]) -> Result<Vec<u8>> {
    anyhow::bail!("Windows DPAPI is required to read API keys")
}

#[cfg(windows)]
fn blob_bytes(blob: &CRYPT_INTEGER_BLOB) -> Vec<u8> {
    if blob.pbData.is_null() || blob.cbData == 0 {
        return Vec::new();
    }
    unsafe { std::slice::from_raw_parts(blob.pbData, blob.cbData as usize) }.to_vec()
}

#[cfg(windows)]
fn free_blob(blob: &CRYPT_INTEGER_BLOB) {
    if !blob.pbData.is_null() {
        unsafe {
            let _ = LocalFree(blob.pbData as *mut core::ffi::c_void);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn roundtrip_stores_encrypted_and_removes_key() {
        let dir = std::env::temp_dir().join(format!(
            "jarvis-secrets-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or_default()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("jarvis.db");
        let secret = "tvly-test-secret-value";

        set(&db_path, TAVILY_API_KEY, Some(secret)).unwrap();
        assert_eq!(get(&db_path, TAVILY_API_KEY).as_deref(), Some(secret));

        let raw = std::fs::read(store_path(&db_path)).unwrap();
        assert!(
            !raw.windows(secret.len())
                .any(|window| window == secret.as_bytes()),
            "API key must not be stored in plaintext"
        );

        set(&db_path, TAVILY_API_KEY, None).unwrap();
        assert!(get(&db_path, TAVILY_API_KEY).is_none());
        assert!(!store_path(&db_path).exists());

        let _ = std::fs::remove_dir_all(dir);
    }
}
