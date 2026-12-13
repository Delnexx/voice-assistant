//! Downloadable local model catalog.
//!
//! Everything is stored strictly below `<app_dir>/models/stt` or
//! `<app_dir>/models/tts`. Downloads are performed by the desktop shell with a
//! `.part` file that is renamed only after a complete transfer.

use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::config;

#[derive(Debug, Clone, Copy)]
pub struct ModelFileSpec {
    pub name: &'static str,
    pub url: &'static str,
    pub size: u64,
}

#[derive(Debug, Clone, Copy)]
pub struct ModelSpec {
    pub id: &'static str,
    pub group: ModelGroup,
    pub label: &'static str,
    pub detail: &'static str,
    /// Path relative to `<app_dir>/models`.
    pub dir: &'static str,
    pub files: &'static [ModelFileSpec],
    /// Supertonic/Silero are materialised by their Python runtime.
    pub runtime: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelGroup {
    Stt,
    Tts,
}

#[derive(Debug, Clone, Serialize)]
pub struct ModelStatus {
    pub id: String,
    pub group: ModelGroup,
    pub label: String,
    pub detail: String,
    pub installed: bool,
    pub size_bytes: u64,
    pub total_bytes: u64,
    pub path: String,
}

#[cfg(test)]
const PARAKEET_BASE: &str =
    "https://huggingface.co/csukuangfj/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8/resolve/main";

const PARAKEET_FILES: &[ModelFileSpec] = &[
    ModelFileSpec {
        name: "encoder.int8.onnx",
        url: "https://huggingface.co/csukuangfj/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8/resolve/main/encoder.int8.onnx",
        size: 652_184_281,
    },
    ModelFileSpec {
        name: "decoder.int8.onnx",
        url: "https://huggingface.co/csukuangfj/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8/resolve/main/decoder.int8.onnx",
        size: 11_845_275,
    },
    ModelFileSpec {
        name: "joiner.int8.onnx",
        url: "https://huggingface.co/csukuangfj/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8/resolve/main/joiner.int8.onnx",
        size: 6_355_277,
    },
    ModelFileSpec {
        name: "tokens.txt",
        url: "https://huggingface.co/csukuangfj/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8/resolve/main/tokens.txt",
        size: 93_939,
    },
];

const GIGAAM_FILES: &[ModelFileSpec] = &[ModelFileSpec {
    name: "gigaam-v4-rnnt-q8_0.gguf",
    url: "https://huggingface.co/amx-community/GigaAM-v4-GGUF/resolve/main/gigaam-v4-rnnt-q8_0.gguf",
    size: 270_000_000,
}];

const PIPER_FILES: &[ModelFileSpec] = &[
    ModelFileSpec {
        name: "ru_RU-irina-medium.onnx",
        url: "https://huggingface.co/rhasspy/piper-voices/resolve/main/ru/ru_RU/irina/medium/ru_RU-irina-medium.onnx",
        size: 63_000_000,
    },
    ModelFileSpec {
        name: "ru_RU-irina-medium.onnx.json",
        url: "https://huggingface.co/rhasspy/piper-voices/resolve/main/ru/ru_RU/irina/medium/ru_RU-irina-medium.onnx.json",
        size: 8_000,
    },
    ModelFileSpec {
        name: "en_US-lessac-medium.onnx",
        url: "https://huggingface.co/rhasspy/piper-voices/resolve/main/en/en_US/lessac/medium/en_US-lessac-medium.onnx",
        size: 63_000_000,
    },
    ModelFileSpec {
        name: "en_US-lessac-medium.onnx.json",
        url: "https://huggingface.co/rhasspy/piper-voices/resolve/main/en/en_US/lessac/medium/en_US-lessac-medium.onnx.json",
        size: 8_000,
    },
];

pub const SPECS: &[ModelSpec] = &[
    ModelSpec {
        id: "gigaam",
        group: ModelGroup::Stt,
        label: "GigaAM-v4",
        detail: "Русский и английский, лёгкий и быстрый",
        dir: "stt/gigaam",
        files: GIGAAM_FILES,
        runtime: false,
    },
    ModelSpec {
        id: "parakeet",
        group: ModelGroup::Stt,
        label: "Parakeet-TDT 0.6B v3",
        detail: "25 европейских языков, включая русский и английский",
        dir: "stt/parakeet-tdt-0.6b-v3-int8",
        files: PARAKEET_FILES,
        runtime: false,
    },
    ModelSpec {
        id: "qwen",
        group: ModelGroup::Stt,
        label: "Qwen3-ASR 1.7B",
        detail: "Необязательный локальный запасной движок",
        dir: "stt/qwen3-asr-1.7b-int8",
        files: &[],
        runtime: false,
    },
    ModelSpec {
        id: "supertonic",
        group: ModelGroup::Tts,
        label: "Supertonic 3",
        detail: "Естественный русский голос, 10 тембров",
        dir: "tts/supertonic",
        files: &[],
        runtime: true,
    },
    ModelSpec {
        id: "silero",
        group: ModelGroup::Tts,
        label: "Silero v5",
        detail: "Тёплый русский голос, работает офлайн",
        dir: "tts/silero",
        files: &[],
        runtime: true,
    },
    ModelSpec {
        id: "piper",
        group: ModelGroup::Tts,
        label: "Piper",
        detail: "Лёгкий локальный голос для русского и английского",
        dir: "tts/piper",
        files: PIPER_FILES,
        runtime: false,
    },
];

pub fn models_root() -> PathBuf {
    config::app_dir().join("models")
}

pub fn stt_root() -> PathBuf {
    models_root().join("stt")
}

pub fn tts_root() -> PathBuf {
    models_root().join("tts")
}

pub fn spec(id: &str) -> Option<&'static ModelSpec> {
    SPECS.iter().find(|spec| spec.id == id)
}

pub fn spec_dir(spec: &ModelSpec) -> PathBuf {
    models_root().join(spec.dir)
}

pub fn status(spec: &ModelSpec) -> ModelStatus {
    let dir = spec_dir(spec);
    let total_bytes = spec.files.iter().map(|file| file.size).sum();
    let size_bytes = if spec.runtime {
        dir_size(&dir)
    } else {
        spec.files
            .iter()
            .map(|file| {
                std::fs::metadata(dir.join(file.name))
                    .map(|meta| meta.len())
                    .unwrap_or(0)
            })
            .sum()
    };
    let mut installed = if spec.runtime {
        runtime_ready(spec, &dir)
    } else if spec.files.is_empty() {
        dir.exists() || legacy_qwen_dir().exists()
    } else {
        spec.files.iter().all(|file| dir.join(file.name).exists())
    };
    let mut size_bytes = size_bytes;
    if spec.id == "gigaam" && !installed {
        let legacy =
            config::resolve_runtime_path("models/gigaam-v4-audiocpp/gigaam-v4-rnnt-q8_0.gguf");
        if legacy.exists() {
            installed = true;
            size_bytes = std::fs::metadata(&legacy)
                .map(|meta| meta.len())
                .unwrap_or(0);
        }
    }
    ModelStatus {
        id: spec.id.to_string(),
        group: spec.group,
        label: spec.label.to_string(),
        detail: spec.detail.to_string(),
        installed,
        size_bytes,
        total_bytes,
        path: dir.to_string_lossy().to_string(),
    }
}

pub fn statuses() -> Vec<ModelStatus> {
    SPECS.iter().map(status).collect()
}

fn runtime_ready(spec: &ModelSpec, dir: &Path) -> bool {
    let python = match spec.id {
        "supertonic" => config::resolve_runtime_path("supertonic-venv/Scripts/python.exe"),
        "silero" => config::resolve_runtime_path("silero-venv/Scripts/python.exe"),
        _ => return false,
    };
    python.exists() && runtime_cache_ready(spec.id, dir)
}

pub const RUNTIME_MARKER: &str = ".installed";

/// Write the completion marker only after a runtime/model finishes loading
/// successfully. Status checks look for this marker or a real model artifact.
pub fn mark_runtime_installed(engine: &str) -> std::io::Result<()> {
    let dir = tts_root().join(engine);
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join(RUNTIME_MARKER), b"ok\n")
}

fn runtime_cache_ready(spec_id: &str, dir: &Path) -> bool {
    if dir.join(RUNTIME_MARKER).is_file() {
        return true;
    }
    let expected: &[&str] = match spec_id {
        "supertonic" => &["onnx", "safetensors", "bin"],
        "silero" => &["pt", "onnx", "jit"],
        _ => return false,
    };
    has_model_artifact(dir, expected)
}

fn has_model_artifact(dir: &Path, extensions: &[&str]) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if metadata.is_dir() {
            if has_model_artifact(&path, extensions) {
                return true;
            }
            continue;
        }
        if metadata.len() == 0 {
            continue;
        }
        let extension = path
            .extension()
            .and_then(|value| value.to_str())
            .map(str::to_lowercase);
        if extension
            .as_deref()
            .is_some_and(|ext| extensions.contains(&ext))
        {
            return true;
        }
    }
    false
}

fn legacy_qwen_dir() -> PathBuf {
    config::resolve_runtime_path("models/qwen3-asr-1.7b-int8")
}

pub fn parakeet_ready(dir: &Path) -> bool {
    [
        "encoder.int8.onnx",
        "decoder.int8.onnx",
        "joiner.int8.onnx",
        "tokens.txt",
    ]
    .iter()
    .all(|name| dir.join(name).exists())
}

fn dir_size(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| {
            entry
                .metadata()
                .map(|meta| {
                    if meta.is_dir() {
                        dir_size(&entry.path())
                    } else {
                        meta.len()
                    }
                })
                .unwrap_or(0)
        })
        .sum()
}

/// True when the platform-specific Python runtime needed by a TTS engine is
/// present. The desktop UI uses this to explain what is missing.
pub fn runtime_python(engine: &str) -> Option<PathBuf> {
    let path = match engine {
        "supertonic" => config::resolve_runtime_path("supertonic-venv/Scripts/python.exe"),
        "silero" => config::resolve_runtime_path("silero-venv/Scripts/python.exe"),
        _ => return None,
    };
    path.exists().then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_ids_are_unique_and_inside_model_roots() {
        let mut ids = std::collections::HashSet::new();
        for spec in SPECS {
            assert!(ids.insert(spec.id), "duplicate id {}", spec.id);
            let dir = spec_dir(spec);
            let root = models_root();
            assert!(dir.starts_with(&root));
            match spec.group {
                ModelGroup::Stt => assert!(dir.starts_with(stt_root())),
                ModelGroup::Tts => assert!(dir.starts_with(tts_root())),
            }
        }
    }

    #[test]
    fn model_paths_are_resolved_below_the_app_models_directory() {
        assert!(stt_root().ends_with("models\\stt") || stt_root().ends_with("models/stt"));
        assert!(tts_root().ends_with("models\\tts") || tts_root().ends_with("models/tts"));
        let parakeet = spec("parakeet").expect("parakeet spec");
        let dir = spec_dir(parakeet);
        assert!(dir.starts_with(stt_root()));
        assert!(dir.ends_with("parakeet-tdt-0.6b-v3-int8"));
    }

    #[test]
    fn runtime_cache_requires_a_real_model_artifact() {
        let dir = std::env::temp_dir().join(format!(
            "jarvis-runtime-cache-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or_default()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!runtime_cache_ready("supertonic", &dir));

        // Lock/partial/log files alone must not count as an installation.
        std::fs::write(dir.join("model.onnx.lock"), b"x").unwrap();
        std::fs::write(dir.join("download.log"), b"x").unwrap();
        std::fs::write(dir.join("empty.safetensors"), b"").unwrap();
        assert!(!runtime_cache_ready("supertonic", &dir));

        let nested = dir.join("hub").join("model");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(nested.join("weights.onnx"), b"weights").unwrap();
        assert!(runtime_cache_ready("supertonic", &dir));
        assert!(runtime_cache_ready("silero", &dir));

        std::fs::write(nested.join("voice.pt"), b"voice").unwrap();
        assert!(runtime_cache_ready("silero", &dir));

        let marker = dir.join(RUNTIME_MARKER);
        std::fs::write(&marker, b"ok\n").unwrap();
        assert!(runtime_cache_ready("supertonic", &dir));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn parakeet_requires_all_four_files() {
        let dir = std::env::temp_dir().join(format!(
            "jarvis-parakeet-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or_default()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!parakeet_ready(&dir));
        for file in PARAKEET_FILES {
            std::fs::write(dir.join(file.name), b"x").unwrap();
        }
        assert!(parakeet_ready(&dir));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn parakeet_urls_share_the_pinned_repository() {
        for file in PARAKEET_FILES {
            assert!(file.url.starts_with(PARAKEET_BASE));
            assert!(file.size > 0);
        }
    }
}
