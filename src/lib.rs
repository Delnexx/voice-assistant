//! Reusable JARVIS runtime: voice loop, LLM/tool orchestration, and Windows
//! integrations shared by the CLI and future desktop shells.

pub mod aliases;
pub mod android_dj;
pub mod audio;
pub mod audio_output;
pub mod config;
pub mod confirm;
pub mod engine;
pub mod env_store;
pub mod llm;
pub mod logs;
pub mod mcp;
pub mod mcp_catalog;
pub mod memory;
pub mod models;
pub mod pc_control;
pub mod provider_models;
pub mod secrets;
pub mod spotify_cli;
pub mod stt;
pub mod tools;
pub mod tts;
pub mod vision;
pub mod wake;
pub mod windows_media;

pub use audio_output::AudioDevice;
pub use config::{BargeMode, Config};
pub use engine::{
    AssistantState, ChatAttachment, EngineCommand, EngineEvent, EngineHandle, JarvisEngine,
};
