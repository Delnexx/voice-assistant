use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use rmcp::ServiceExt;
use rmcp::model::CallToolRequestParams;
use rmcp::service::{Peer, RoleClient, RunningService};
use rmcp::transport::TokioChildProcess;
use serde_json::{Map, Value, json};
use tokio::process::Command;
use tokio::sync::{Mutex, OnceCell};
use tokio::time::timeout;

use crate::config;

const MAX_TOOL_OUTPUT_CHARS: usize = 20_000;

fn default_startup() -> u64 {
    45
}
fn default_call() -> u64 {
    30
}

#[derive(Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServerConfig {
    command: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: HashMap<String, String>,
    #[serde(default = "default_startup")]
    startup_timeout_secs: u64,
    #[serde(default = "default_call")]
    call_timeout_secs: u64,
    #[serde(default)]
    allowed_tools: Option<HashSet<String>>,
    #[serde(default)]
    disabled: bool,
}

#[derive(Default, serde::Deserialize)]
struct ConfigFile {
    #[serde(rename = "mcpServers", default)]
    mcp_servers: HashMap<String, ServerConfig>,
    #[serde(default)]
    servers: HashMap<String, ServerConfig>,
}

#[derive(Clone)]
pub struct McpTool {
    server: String,
    name: String,
    exposed: String,
    description: String,
    input_schema: Value,
}

struct Server {
    _service: RunningService<RoleClient, ()>,
    peer: Peer<RoleClient>,
    tools: Vec<McpTool>,
    call_timeout_secs: u64,
}

pub struct McpRegistry {
    servers: HashMap<String, Arc<Mutex<Server>>>,
    tools: Vec<McpTool>,
    schemas: Vec<Value>,
}

impl McpRegistry {
    fn empty() -> Self {
        McpRegistry {
            servers: HashMap::new(),
            tools: Vec::new(),
            schemas: Vec::new(),
        }
    }

    fn schemas(&self) -> Vec<Value> {
        self.schemas.clone()
    }

    async fn call(&self, exposed: &str, args: &Value) -> Option<Result<String>> {
        let tool = self.tools.iter().find(|tool| tool.exposed == exposed)?;
        let server = self.servers.get(&tool.server)?.clone();

        let (peer, original_name, call_timeout) = {
            let guard = server.lock().await;
            (
                guard.peer.clone(),
                tool.name.clone(),
                Duration::from_secs(guard.call_timeout_secs),
            )
        };

        let arguments = match args {
            Value::Object(map) => map.clone(),
            _ => Map::new(),
        };
        let params = CallToolRequestParams::new(original_name.clone()).with_arguments(arguments);

        let result = match timeout(call_timeout, peer.call_tool(params)).await {
            Ok(Ok(result)) => result,
            Ok(Err(err)) => return Some(Err(anyhow!("MCP {}: {err}", tool.server))),
            Err(_) => {
                return Some(Err(anyhow!(
                    "MCP {}: таймаут {} с",
                    tool.server,
                    call_timeout.as_secs()
                )));
            }
        };

        let mut parts = Vec::new();
        for block in &result.content {
            if let Some(text) = block.as_text() {
                parts.push(text.text.clone());
            }
        }
        let mut text = parts.join("\n");
        if text.is_empty() {
            text = "OK".to_string();
        }
        let text = truncate_chars(&text, MAX_TOOL_OUTPUT_CHARS);

        if result.is_error.unwrap_or(false) {
            return Some(Err(anyhow!("MCP {}: {text}", tool.server)));
        }
        Some(Ok(text))
    }
}

fn truncate_chars(value: &str, max: usize) -> String {
    if value.chars().count() <= max {
        return value.to_string();
    }
    let mut out: String = value.chars().take(max).collect();
    out.push_str("\n...[truncated]");
    out
}

fn exposed_name(server: &str, tool: &str) -> String {
    let clean = |value: &str| -> String {
        value
            .chars()
            .map(|ch| {
                if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
                    ch
                } else {
                    '_'
                }
            })
            .collect()
    };
    let mut name = format!("mcp__{}__{}", clean(server), clean(tool));
    if name.len() > 64 {
        name.truncate(64);
    }
    name
}

fn schema_for(tool: &McpTool) -> Value {
    json!({
        "type": "function",
        "function": {
            "name": tool.exposed,
            "description": format!("[MCP:{}] {}", tool.server, tool.description),
            "parameters": tool.input_schema
        }
    })
}

fn expand_env(value: &str) -> String {
    if let Some(name) = value
        .strip_prefix("${")
        .and_then(|rest| rest.strip_suffix('}'))
    {
        std::env::var(name).unwrap_or_default()
    } else {
        value.to_string()
    }
}

fn build_command(program: &str, args: &[String]) -> Command {
    // npx on Windows is npx.cmd, so it needs cmd.exe. uvx is a normal .exe.
    let mut command = if cfg!(windows)
        && (program.eq_ignore_ascii_case("npx")
            || program.ends_with(".cmd")
            || program.ends_with(".bat"))
    {
        let mut cmd = Command::new("cmd");
        cmd.arg("/C").arg(if program.eq_ignore_ascii_case("npx") {
            "npx.cmd"
        } else {
            program
        });
        cmd
    } else {
        Command::new(program)
    };

    command.args(args);

    #[cfg(windows)]
    {
        // Do not flash a console window for every MCP server.
        command.creation_flags(0x0800_0000);
    }

    command
}

async fn start_server(name: &str, cfg: &ServerConfig) -> Result<Server> {
    let mut command = build_command(&cfg.command, &cfg.args);
    command.kill_on_drop(true);
    for (key, value) in &cfg.env {
        command.env(key, expand_env(value));
    }

    let startup = Duration::from_secs(cfg.startup_timeout_secs);
    let (transport, _stderr) = TokioChildProcess::builder(command)
        .stderr(std::process::Stdio::null())
        .spawn()
        .with_context(|| format!("MCP {name}: failed to spawn {}", cfg.command))?;

    let service: RunningService<RoleClient, ()> = timeout(startup, ().serve(transport))
        .await
        .map_err(|_| anyhow!("MCP {name}: initialize timeout"))?
        .with_context(|| format!("MCP {name}: initialize failed"))?;

    let peer = service.peer().clone();
    let raw_tools = timeout(startup, peer.list_all_tools())
        .await
        .map_err(|_| anyhow!("MCP {name}: tools/list timeout"))?
        .with_context(|| format!("MCP {name}: tools/list failed"))?;

    let mut tools = Vec::new();
    for tool in raw_tools {
        let tool_name = tool.name.to_string();
        if let Some(allowed) = &cfg.allowed_tools {
            if !allowed.contains(&tool_name) {
                continue;
            }
        }
        let input_schema = Value::Object((*tool.input_schema).clone());
        tools.push(McpTool {
            server: name.to_string(),
            name: tool_name.clone(),
            exposed: exposed_name(name, &tool_name),
            description: tool.description.as_deref().unwrap_or("").to_string(),
            input_schema,
        });
    }

    Ok(Server {
        _service: service,
        peer,
        tools,
        call_timeout_secs: cfg.call_timeout_secs,
    })
}

async fn load() -> McpRegistry {
    let started = Instant::now();
    let debug = config::debug_enabled();
    let path = crate::config::resolve_runtime_path("mcp.json");
    let Ok(raw) = std::fs::read_to_string(&path) else {
        if debug {
            eprintln!(
                "[{}] [mcp] no mcp.json; mcp_init_ms={}ms",
                config::log_timestamp(),
                started.elapsed().as_millis()
            );
        }
        return McpRegistry::empty();
    };
    let raw = raw.trim_start_matches('\u{feff}');
    let Ok(config) = serde_json::from_str::<ConfigFile>(raw) else {
        eprintln!("mcp.json: invalid JSON");
        if debug {
            eprintln!(
                "[{}] [mcp] invalid mcp.json; mcp_init_ms={}ms",
                config::log_timestamp(),
                started.elapsed().as_millis()
            );
        }
        return McpRegistry::empty();
    };

    let mut configured = config.mcp_servers;
    configured.extend(config.servers);

    let mut servers = HashMap::new();
    let mut tools = Vec::new();

    for (name, server_cfg) in configured {
        if server_cfg.disabled {
            continue;
        }
        let server_started = Instant::now();
        match start_server(&name, &server_cfg).await {
            Ok(server) => {
                eprintln!("MCP {name}: {} tools", server.tools.len());
                if debug {
                    eprintln!(
                        "[{}] [mcp] {name}: tools={} duration={}ms",
                        config::log_timestamp(),
                        server.tools.len(),
                        server_started.elapsed().as_millis()
                    );
                }
                tools.extend(server.tools.clone());
                servers.insert(name.clone(), Arc::new(Mutex::new(server)));
            }
            Err(err) => {
                eprintln!("MCP {name}: {err}");
                if debug {
                    eprintln!(
                        "[{}] [mcp] {name}: failed after {}ms",
                        config::log_timestamp(),
                        server_started.elapsed().as_millis()
                    );
                }
            }
        }
    }

    let mut seen = HashSet::new();
    for tool in &mut tools {
        let base = tool.exposed.clone();
        let mut candidate = base.clone();
        let mut index = 2;
        while !seen.insert(candidate.clone()) {
            candidate = format!("{base}_{index}");
            index += 1;
        }
        tool.exposed = candidate;
    }

    let schemas = tools.iter().map(schema_for).collect();
    if debug {
        eprintln!(
            "[{}] [mcp] init done: servers={} tools={} mcp_init_ms={}ms",
            config::log_timestamp(),
            servers.len(),
            tools.len(),
            started.elapsed().as_millis()
        );
    }
    McpRegistry {
        servers,
        tools,
        schemas,
    }
}

static REGISTRY: std::sync::OnceLock<McpRegistry> = std::sync::OnceLock::new();
static INIT: OnceCell<()> = OnceCell::const_new();

pub async fn init() {
    INIT.get_or_init(|| async {
        let registry = load().await;
        let _ = REGISTRY.set(registry);
    })
    .await;
}

pub fn schemas() -> Vec<Value> {
    REGISTRY.get().map(McpRegistry::schemas).unwrap_or_default()
}

pub async fn call(name: &str, args: &Value) -> Option<Result<String>> {
    REGISTRY.get()?.call(name, args).await
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::process::Command;

    #[test]
    fn spotify_mcp_script_passes_self_test() {
        let script = Path::new("mcp_spotify.mjs");
        assert!(
            script.is_file(),
            "mcp_spotify.mjs must exist in the working directory"
        );
        let output = Command::new("node")
            .arg(script)
            .arg("--self-test")
            .output()
            .expect("run node mcp_spotify.mjs --self-test");
        assert!(
            output.status.success(),
            "stdout={}\nstderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
