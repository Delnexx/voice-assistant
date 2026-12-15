use std::sync::OnceLock;

use serde::Deserialize;

use crate::config::resolve_runtime_path;

/// Optional personal overrides from `aliases.json` in the repository root
/// (gitignored). Missing or invalid files simply leave the defaults in place.
#[derive(Debug, Default, Deserialize)]
pub struct AliasConfig {
    #[serde(default)]
    pub asr_replacements: Vec<AsrReplacement>,
    #[serde(default)]
    pub local_playlists: Vec<LocalPlaylist>,
}

#[derive(Debug, Deserialize)]
pub struct AsrReplacement {
    pub pattern: String,
    pub replacement: String,
    #[serde(default)]
    pub requires_any: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct LocalPlaylist {
    pub playlist: String,
    #[serde(default)]
    pub aliases: Vec<String>,
}

pub fn load() -> &'static AliasConfig {
    static CONFIG: OnceLock<AliasConfig> = OnceLock::new();
    CONFIG.get_or_init(|| {
        let path = resolve_runtime_path("aliases.json");
        let Ok(raw) = std::fs::read_to_string(&path) else {
            return AliasConfig::default();
        };
        match parse(&raw) {
            Ok(config) => config,
            Err(err) => {
                eprintln!("aliases.json: {err}; personal overrides disabled");
                AliasConfig::default()
            }
        }
    })
}

fn parse(raw: &str) -> Result<AliasConfig, serde_json::Error> {
    serde_json::from_str(raw.trim_start_matches('\u{feff}'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_overrides_and_optional_requires_any() {
        let config = parse(
            r#"{
                "asr_replacements": [
                    {"pattern": "x", "replacement": "y"},
                    {"pattern": "port", "replacement": "P", "requires_any": ["CONTEXT"]}
                ],
                "local_playlists": [
                    {"playlist": "local", "aliases": ["mine", "loc"]}
                ],
                "tts_words": {"word": "ворд"}
            }"#,
        )
        .unwrap();

        assert_eq!(config.asr_replacements.len(), 2);
        assert_eq!(config.asr_replacements[0].replacement, "y");
        assert!(config.asr_replacements[0].requires_any.is_empty());
        assert_eq!(config.asr_replacements[1].requires_any, ["CONTEXT"]);
        assert_eq!(config.local_playlists[0].playlist, "local");
        assert_eq!(config.local_playlists[0].aliases, ["mine", "loc"]);
    }

    #[test]
    fn empty_object_uses_empty_defaults() {
        let config = parse("{}").unwrap();
        assert!(config.asr_replacements.is_empty());
        assert!(config.local_playlists.is_empty());
    }

    #[test]
    fn tracked_example_parses() {
        let config = parse(include_str!("../aliases.example.json")).unwrap();
        assert!(!config.asr_replacements.is_empty());
        assert!(!config.local_playlists.is_empty());
    }
}
