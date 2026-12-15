//! Internal MCP server catalog: searches GitHub repositories that provide MCP
//! servers, extracts a local stdio install configuration from their README,
//! and returns ready-to-fill entries for the Settings → Services UI.

use std::collections::BTreeMap;
use std::time::Duration;

use anyhow::{Context, Result};
use futures_util::future::join_all;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpInstallSpec {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpCatalogEntry {
    pub id: String,
    pub suggested_name: String,
    pub name: String,
    pub description: String,
    pub repo: String,
    pub url: String,
    pub category: String,
    pub stars: u64,
    pub source: String,
    pub catalog_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub install: Option<McpInstallSpec>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub install_note: Option<String>,
}

#[derive(Debug, Clone)]
struct RepoInfo {
    full_name: String,
    default_branch: String,
    description: String,
    html_url: String,
    stars: u64,
    name: String,
    suggested_name: String,
    category: String,
}

/// Search GitHub for MCP server repositories matching the query and enrich
/// each result with an install config parsed from its README.
pub async fn search(query: &str) -> Result<Vec<McpCatalogEntry>> {
    let query = query.trim();
    if query.is_empty() {
        anyhow::bail!("Введите запрос для поиска MCP-серверов.");
    }
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .user_agent("jarvis-rs/0.1")
        .build()?;

    let lower = query.to_lowercase();
    let search_query = if lower.contains("mcp") {
        query.to_string()
    } else {
        format!("{query} mcp server")
    };
    let url = reqwest::Url::parse_with_params(
        "https://api.github.com/search/repositories",
        &[
            ("q", search_query.as_str()),
            ("sort", "stars"),
            ("order", "desc"),
            ("per_page", "10"),
        ],
    )?;
    let mut request = client
        .get(url)
        .header(reqwest::header::ACCEPT, "application/vnd.github+json");
    if let Some(token) = github_token() {
        request = request.bearer_auth(token);
    }
    let response = request
        .send()
        .await
        .context("Не удалось подключиться к GitHub API.")?;
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    if !status.is_success() {
        anyhow::bail!("Поиск по GitHub недоступен: HTTP {status}");
    }
    let payload: Value =
        serde_json::from_str(&text).context("GitHub вернул некорректный ответ.")?;
    let repos: Vec<RepoInfo> = payload["items"]
        .as_array()
        .into_iter()
        .flatten()
        .take(10)
        .filter_map(repo_from_item)
        .collect();
    if repos.is_empty() {
        return Ok(Vec::new());
    }

    let lookups = repos.into_iter().map(|repo| {
        let client = client.clone();
        async move {
            let readme = fetch_readme(&client, &repo.full_name, &repo.default_branch).await;
            let install = readme.as_deref().and_then(extract_install_spec);
            let install_note = install_note(install.as_ref());
            let catalog_url = format!(
                "https://mcpservers.org/ru/search?query={}",
                urlencoding::encode(&repo.name)
            );
            McpCatalogEntry {
                id: repo.full_name.clone(),
                suggested_name: repo.suggested_name,
                name: repo.name,
                description: repo.description,
                repo: repo.full_name,
                url: repo.html_url,
                category: repo.category,
                stars: repo.stars,
                source: "github".to_string(),
                catalog_url,
                install,
                install_note,
            }
        }
    });
    let entries = join_all(lookups).await;
    Ok(entries)
}

fn github_token() -> Option<String> {
    std::env::var("GITHUB_TOKEN")
        .or_else(|_| std::env::var("GH_TOKEN"))
        .ok()
        .map(|token| token.trim().to_string())
        .filter(|token| !token.is_empty())
}

fn repo_from_item(item: &Value) -> Option<RepoInfo> {
    let full_name = item["full_name"].as_str()?.trim().to_string();
    if full_name.is_empty() {
        return None;
    }
    let description = item["description"]
        .as_str()
        .unwrap_or("")
        .trim()
        .to_string();
    let topics: Vec<String> = item["topics"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect();
    let name = display_name(&full_name, &description);
    Some(RepoInfo {
        suggested_name: suggested_server_name(&full_name, &name),
        default_branch: item["default_branch"]
            .as_str()
            .unwrap_or("main")
            .to_string(),
        html_url: item["html_url"].as_str().unwrap_or("").trim().to_string(),
        stars: item["stargazers_count"].as_u64().unwrap_or(0),
        category: infer_category(&full_name, &description, &topics),
        full_name,
        description,
        name,
    })
}

async fn fetch_readme(
    client: &reqwest::Client,
    full_name: &str,
    default_branch: &str,
) -> Option<String> {
    let mut branches = vec![default_branch.to_string()];
    if default_branch != "main" {
        branches.push("main".to_string());
    }
    for branch in branches {
        for filename in ["README.md", "readme.md", "README.MD"] {
            let url = format!("https://raw.githubusercontent.com/{full_name}/{branch}/{filename}");
            let Ok(response) = client.get(&url).send().await else {
                continue;
            };
            if !response.status().is_success() {
                continue;
            }
            if let Ok(text) = response.text().await {
                if !text.trim().is_empty() {
                    return Some(text);
                }
            }
        }
    }
    None
}

fn display_name(full_name: &str, _description: &str) -> String {
    let repo = full_name.rsplit('/').next().unwrap_or(full_name);
    let lower = repo.to_lowercase();
    let base = lower
        .trim_end_matches("-mcp-server")
        .trim_end_matches("_mcp_server")
        .trim_end_matches("-mcp")
        .trim_end_matches("_mcp")
        .trim_end_matches("-server")
        .trim_end_matches("_server")
        .trim_matches(['-', '_']);
    let base = if base.is_empty() { repo } else { base };
    let mut words: Vec<String> = base
        .split(['-', '_', ' '])
        .filter(|word| !word.is_empty())
        .map(capitalize)
        .collect();
    if words.is_empty() {
        words.push("MCP".to_string());
    }
    let mut name = words.join(" ");
    if name.eq_ignore_ascii_case("github") {
        name = "GitHub".to_string();
    }
    if !name.to_lowercase().contains("mcp") {
        name.push_str(" MCP");
    }
    name
}

fn capitalize(word: &str) -> String {
    let mut chars = word.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    first.to_uppercase().collect::<String>() + chars.as_str()
}

fn suggested_server_name(full_name: &str, display: &str) -> String {
    let repo = full_name.rsplit('/').next().unwrap_or(full_name);
    let lower = repo.to_lowercase();
    let mut base = lower
        .trim_end_matches("-mcp-server")
        .trim_end_matches("_mcp_server")
        .trim_end_matches("-mcp")
        .trim_end_matches("_mcp")
        .trim_end_matches("-server")
        .trim_end_matches("_server")
        .trim_matches(['-', '_'])
        .to_string();
    if base.is_empty() || base == "servers" || base == "server" {
        base = display
            .to_lowercase()
            .split_whitespace()
            .find(|word| *word != "mcp" && *word != "server")
            .unwrap_or("mcp")
            .to_string();
    }
    let slug: String = base
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
                ch
            } else {
                '-'
            }
        })
        .collect();
    let slug = slug.trim_matches('-');
    if slug.is_empty() {
        "mcp".to_string()
    } else {
        slug.to_string()
    }
}

fn infer_category(full_name: &str, description: &str, topics: &[String]) -> String {
    let text = format!(
        "{} {} {}",
        full_name.to_lowercase(),
        description.to_lowercase(),
        topics.join(" ").to_lowercase()
    );
    let has = |words: &[&str]| words.iter().any(|word| text.contains(word));
    if has(&[
        "version control",
        "github",
        "gitlab",
        "bitbucket",
        "repository",
        "pull request",
        "git ",
    ]) || topics.iter().any(|topic| topic.eq_ignore_ascii_case("git"))
    {
        "Контроль версий".to_string()
    } else if has(&[
        "browser",
        "playwright",
        "puppeteer",
        "selenium",
        "web scraping",
    ]) {
        "Браузер".to_string()
    } else if has(&[
        "database", "sqlite", "postgres", "mysql", "mongodb", "redis", "sql ",
    ]) {
        "База данных".to_string()
    } else if has(&[
        "search engine",
        "web search",
        "tavily",
        "brave search",
        "google search",
    ]) {
        "Поиск".to_string()
    } else if has(&[
        "file system",
        "filesystem",
        "local files",
        "files and folders",
    ]) {
        "Файлы".to_string()
    } else if has(&["memory", "knowledge base", "vector database"]) {
        "Память".to_string()
    } else if has(&[
        "slack",
        "discord",
        "telegram",
        "whatsapp",
        "email",
        "gmail",
        "messenger",
    ]) {
        "Коммуникации".to_string()
    } else if has(&["docker", "kubernetes", "aws", "azure", "gcp", "cloud"]) {
        "Облако и DevOps".to_string()
    } else if has(&[
        "calendar",
        "notion",
        "todo",
        "task",
        "productivity",
        "notes",
    ]) {
        "Продуктивность".to_string()
    } else if has(&["payment", "stripe", "finance", "trading", "crypto"]) {
        "Финансы".to_string()
    } else {
        "Инструменты".to_string()
    }
}

fn install_note(spec: Option<&McpInstallSpec>) -> Option<String> {
    let spec = spec?;
    let mut notes = Vec::new();
    match spec.command.to_lowercase().as_str() {
        "docker" => notes.push("Нужен Docker"),
        "npx" | "bunx" => notes.push("Нужен Node.js / npx"),
        "uvx" | "pipx" => notes.push("Нужен uv / pipx"),
        _ => {}
    }
    if !spec.env.is_empty() {
        notes.push("заполните переменные окружения");
    }
    if notes.is_empty() {
        None
    } else {
        Some(notes.join("; "))
    }
}

fn json_code_blocks(readme: &str) -> Vec<String> {
    let mut blocks = Vec::new();
    let mut current: Option<String> = None;
    for line in readme.lines() {
        if line.trim_start().starts_with("```") {
            if let Some(block) = current.take() {
                if !block.trim().is_empty() {
                    blocks.push(block);
                }
            } else {
                current = Some(String::new());
            }
        } else if let Some(block) = current.as_mut() {
            block.push_str(line);
            block.push('\n');
        }
    }
    if let Some(block) = current {
        if !block.trim().is_empty() {
            blocks.push(block);
        }
    }
    blocks
}

fn spec_from_command_object(map: &serde_json::Map<String, Value>) -> Option<McpInstallSpec> {
    let command = map.get("command")?.as_str()?.trim();
    if command.is_empty() || command == "http" || command == "sse" {
        return None;
    }
    let args = map
        .get("args")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let env = map
        .get("env")
        .and_then(Value::as_object)
        .map(|map| {
            map.iter()
                .map(|(key, value)| {
                    let value = value.as_str().unwrap_or("").to_string();
                    (key.clone(), value)
                })
                .collect::<BTreeMap<_, _>>()
        })
        .unwrap_or_default();
    Some(McpInstallSpec {
        command: command.to_string(),
        args,
        env,
    })
}

fn find_spec_in_value(value: &Value) -> Option<McpInstallSpec> {
    match value {
        Value::Object(map) => {
            if map.contains_key("command") {
                if let Some(spec) = spec_from_command_object(map) {
                    return Some(spec);
                }
            }
            for key in ["mcpServers", "servers"] {
                if let Some(inner) = map.get(key) {
                    if let Some(spec) = find_spec_in_value(inner) {
                        return Some(spec);
                    }
                }
            }
            for (key, inner) in map {
                if matches!(key.as_str(), "command" | "args" | "env" | "type" | "url") {
                    continue;
                }
                if let Some(spec) = find_spec_in_value(inner) {
                    return Some(spec);
                }
            }
            None
        }
        Value::Array(items) => items.iter().find_map(find_spec_in_value),
        _ => None,
    }
}

fn shell_words(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    for ch in line.chars() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => current.push(ch),
            None if ch == '\'' || ch == '"' => quote = Some(ch),
            None if ch.is_whitespace() => {
                if !current.is_empty() {
                    words.push(std::mem::take(&mut current));
                }
            }
            None => current.push(ch),
        }
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

fn spec_from_shell_command(line: &str) -> Option<McpInstallSpec> {
    let mut candidate = line.trim();
    if let Some((_, tail)) = candidate.split_once(" -- ") {
        candidate = tail.trim();
    }
    candidate = candidate.strip_prefix("$ ").unwrap_or(candidate).trim();
    let lower = candidate.to_lowercase();
    let strip_prefix = [
        "npx ",
        "uvx ",
        "docker run ",
        "pipx run ",
        "bunx ",
        "node ",
        "python ",
        "python3 ",
    ]
    .iter()
    .find(|prefix| lower.starts_with(*prefix));
    let prefix = strip_prefix?;
    let words = shell_words(candidate);
    if words.len() < 2 {
        return None;
    }
    let command = words[0].clone();
    let mut args = words[1..].to_vec();
    if prefix.starts_with("npx") || prefix.starts_with("bunx") {
        // Keep package args; standard MCP invocation already passes `-y`.
    }
    let mut env = BTreeMap::new();
    if command.eq_ignore_ascii_case("docker") || command.eq_ignore_ascii_case("docker.exe") {
        let mut index = 0;
        while index < args.len() {
            if matches!(args[index].as_str(), "-e" | "--env") {
                if let Some(next) = args.get(index + 1).cloned() {
                    if let Some((key, value)) = next.split_once('=') {
                        let value = if value.starts_with('$') {
                            String::new()
                        } else {
                            value.to_string()
                        };
                        env.insert(key.to_string(), value);
                    } else if !next.is_empty() {
                        env.insert(next, String::new());
                    }
                    index += 2;
                    continue;
                }
            }
            index += 1;
        }
    }
    // Placeholders like <token> cannot be executed verbatim.
    if args
        .iter()
        .any(|arg| arg.contains('<') && arg.contains('>'))
    {
        return None;
    }
    // Trim trailing shell comment artifacts.
    if let Some(last) = args.last() {
        if last == "\\" {
            args.pop();
        }
    }
    Some(McpInstallSpec { command, args, env })
}

/// Extract a local stdio MCP server configuration from README markdown. It
/// supports JSON snippets (`mcpServers`/`servers`/direct `command`) and common
/// CLI examples (`npx`, `uvx`, `docker run`, `pipx run`, `node`, `python`).
pub fn extract_install_spec(readme: &str) -> Option<McpInstallSpec> {
    for block in json_code_blocks(readme) {
        let trimmed = block.trim();
        if !(trimmed.starts_with('{') || trimmed.starts_with('[')) {
            continue;
        }
        if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
            if let Some(spec) = find_spec_in_value(&value) {
                return Some(spec);
            }
        }
    }

    let mut logical_lines = Vec::new();
    let mut buffer = String::new();
    for raw in readme.lines() {
        let trimmed = raw.trim();
        if let Some(stripped) = trimmed.strip_suffix('\\') {
            buffer.push_str(stripped.trim_end());
            buffer.push(' ');
        } else {
            buffer.push_str(trimmed);
            let line = buffer.trim().to_string();
            buffer.clear();
            if !line.is_empty() {
                logical_lines.push(line);
            }
        }
    }
    if !buffer.trim().is_empty() {
        logical_lines.push(buffer.trim().to_string());
    }
    for line in logical_lines {
        if let Some(spec) = spec_from_shell_command(&line) {
            return Some(spec);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{
        McpInstallSpec, display_name, extract_install_spec, infer_category, suggested_server_name,
    };
    use std::collections::BTreeMap;

    #[test]
    fn extracts_command_from_mcp_servers_json() {
        let readme = r#"
# Demo MCP
```json
{
  "mcpServers": {
    "demo": {
      "command": "npx",
      "args": ["-y", "@example/demo-mcp"],
      "env": {"DEMO_TOKEN": "${DEMO_TOKEN}"}
    }
  }
}
```
"#;
        let spec = extract_install_spec(readme).expect("json spec");
        assert_eq!(spec.command, "npx");
        assert_eq!(spec.args, vec!["-y", "@example/demo-mcp"]);
        assert_eq!(
            spec.env.get("DEMO_TOKEN").map(String::as_str),
            Some("${DEMO_TOKEN}")
        );
    }

    #[test]
    fn extracts_docker_command_with_env_placeholders() {
        let readme = r#"
```bash
docker run -i --rm \
  -e DEMO_ACCESS_TOKEN \
  ghcr.io/example/demo-mcp-server
```
"#;
        let spec = extract_install_spec(readme).expect("docker spec");
        assert_eq!(spec.command, "docker");
        assert_eq!(spec.args.first().map(String::as_str), Some("run"));
        assert!(
            spec.args
                .iter()
                .any(|arg| arg == "ghcr.io/example/demo-mcp-server")
        );
        assert!(spec.env.contains_key("DEMO_ACCESS_TOKEN"));
        assert_eq!(
            spec.env.get("DEMO_ACCESS_TOKEN").map(String::as_str),
            Some("")
        );
    }

    #[test]
    fn extracts_uvx_command_from_plain_code_line() {
        let readme = "Run with:\n\n    uvx demo-mcp-server --stdio\n";
        let spec = extract_install_spec(readme).expect("uvx spec");
        assert_eq!(
            spec,
            McpInstallSpec {
                command: "uvx".to_string(),
                args: vec!["demo-mcp-server".to_string(), "--stdio".to_string()],
                env: BTreeMap::new(),
            }
        );
    }

    #[test]
    fn ignores_remote_http_configs_without_local_command() {
        let readme = r#"
```json
{"servers": {"remote": {"type": "http", "url": "https://example.com/mcp"}}}
```
"#;
        assert!(extract_install_spec(readme).is_none());
    }

    #[test]
    fn derives_generic_names_and_categories() {
        assert_eq!(display_name("acme/demo-mcp-server", ""), "Demo MCP");
        assert_eq!(
            suggested_server_name("acme/demo-mcp-server", "Demo MCP"),
            "demo"
        );
        assert_eq!(
            infer_category("acme/git-tools", "Git repository workflow", &[]),
            "Контроль версий"
        );
        assert_eq!(
            infer_category("acme/sqlite-mcp", "Query SQLite database", &[]),
            "База данных"
        );
    }

    #[tokio::test]
    #[ignore = "live GitHub API: searches MCP servers and extracts install config"]
    async fn mcp_catalog_search_live_smoke() {
        let entries = super::search("github").await.expect("catalog search");
        assert!(!entries.is_empty(), "no entries returned");
        let official = entries
            .iter()
            .find(|entry| entry.repo.eq_ignore_ascii_case("github/github-mcp-server"))
            .expect("official GitHub MCP server missing from results");
        assert!(
            official.name.to_lowercase().contains("github")
                && official.category == "Контроль версий",
            "unexpected metadata: {official:?}"
        );
        assert!(
            official.install.is_some(),
            "install config was not extracted: {official:?}"
        );
    }
}
