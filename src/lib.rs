//! Reusable JARVIS runtime: voice loop, LLM/tool orchestration, and Windows
//! integrations shared by the CLI and future desktop shells.

// The built-in tool schema is one large `serde_json::json!` literal.
#![recursion_limit = "256"]

pub mod aliases;
pub mod android_dj;
pub mod audio;
pub mod audio_output;
pub mod config;
pub mod engine;
pub mod input_control;
pub mod llm;
pub mod mcp;
pub mod memory;
pub mod pc_control;
pub mod secrets;
pub mod stt;
pub mod system_control;
pub mod tools;
pub mod tts;
pub mod vision;
pub mod wake;
pub mod windows_media;

pub use audio_output::AudioDevice;
pub use config::{BargeMode, Config};
pub use engine::{AssistantState, EngineCommand, EngineEvent, EngineHandle, JarvisEngine};
