//! Remote model discovery for LLM providers.
//!
//! API keys are resolved from the encrypted local store and provider-specific
//! environment variables (including `.env`). Every provider that has a usable
//! key is queried for its `/models` list independently, so one failing provider
//! never hides the models available from the others. Keys are only ever placed
//! into request headers and are never returned to the UI or logged.

use std::collections::HashSet;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::{Config, LlmProvider};

const ALL_PROVIDERS: [LlmProvider; 9] = [
    LlmProvider::Opencode,
    LlmProvider::Openai,
    LlmProvider::Openrouter,
    LlmProvider::Groq,
    LlmProvider::Deepseek,
    LlmProvider::Gemini,
    LlmProvider::Anthropic,
    LlmProvider::Ollama,
    LlmProvider::Custom,
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderModels {
    pub provider: String,
    pub label: String,
    pub configured: bool,
    pub key_source: String,
    pub base_url: String,
    pub models: Vec<String>,
    pub error: Option<String>,
}

pub fn label(provider: LlmProvider) -> &'static str {
    match provider {
        LlmProvider::Opencode => "OpenCode Go",
        LlmProvider::Openai => "OpenAI",
        LlmProvider::Openrouter => "OpenRouter",
        LlmProvider::Groq => "Groq",
        LlmProvider::Deepseek => "DeepSeek",
        LlmProvider::Gemini => "Gemini",
        LlmProvider::Anthropic => "Anthropic",
        LlmProvider::Ollama => "Ollama / LM Studio",
        LlmProvider::Custom => "Свой адрес",
    }
}

#[cfg(test)]
fn is_local_url(base_url: &str) -> bool {
    let lower = base_url.to_ascii_lowercase();
    lower.contains("localhost") || lower.contains("127.0.0.1") || lower.contains("[::1]")
}

pub fn models_url(provider: LlmProvider, base_url: &str) -> String {
    let base = base_url.trim_end_matches('/');
    if base.is_empty() {
        return String::new();
    }
    if provider == LlmProvider::Anthropic {
        let lower = base.to_ascii_lowercase();
        if lower.ends_with("/v1/messages") {
            return format!("{}/models", &base[..base.len() - "/messages".len()]);
        }
        if lower.ends_with("/v1") {
            return format!("{base}/models");
        }
        return format!("{base}/v1/models");
    }
    let lower = base.to_ascii_lowercase();
    if lower.ends_with("/v1") || lower.ends_with("/openai") {
        format!("{base}/models")
    } else if lower.contains("opencode") {
        format!("{base}/openai/v1/models")
    } else {
        format!("{base}/v1/models")
    }
}

struct Job {
    provider: LlmProvider,
    base_url: String,
    api_key: String,
    key_source: String,
    configured: bool,
}

fn build_jobs(
    cfg: &Config,
    selected: Option<LlmProvider>,
    base_override: Option<String>,
) -> Vec<Job> {
    let mut jobs = Vec::new();
    for provider in ALL_PROVIDERS {
        let selected_here = selected == Some(provider);
        let (api_key, key_source) = cfg.llm_provider_key_info(provider);
        let base_url = if selected_here {
            base_override
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| {
                    if cfg.llm_provider == provider {
                        cfg.base_url.clone()
                    } else {
                        provider.default_base_url().to_string()
                    }
                })
        } else if cfg.llm_provider == provider {
            cfg.base_url.clone()
        } else {
            provider.default_base_url().to_string()
        };

        let configured = match provider {
            LlmProvider::Ollama => true,
            LlmProvider::Custom => !base_url.trim().is_empty(),
            _ => !api_key.trim().is_empty(),
        };

        // List every provider whose key was picked up; local/custom endpoints
        // are only queried when currently selected (or explicitly configured).
        if !selected_here {
            if matches!(provider, LlmProvider::Ollama) {
                continue;
            }
            if provider == LlmProvider::Custom && !configured {
                continue;
            }
            if !configured {
                continue;
            }
        }

        let key_source = if matches!(provider, LlmProvider::Ollama)
            || (provider == LlmProvider::Custom && api_key.trim().is_empty())
        {
            "local".to_string()
        } else {
            key_source.to_string()
        };
        jobs.push(Job {
            provider,
            base_url,
            api_key,
            key_source,
            configured,
        });
    }
    jobs
}

/// Fetch available models for all providers with detected keys plus the
/// currently selected provider (even if its key is missing, so the UI can
/// explain what to add).
pub async fn list(
    cfg: Config,
    selected: Option<LlmProvider>,
    base_override: Option<String>,
) -> Vec<ProviderModels> {
    let jobs = tokio::task::spawn_blocking(move || build_jobs(&cfg, selected, base_override))
        .await
        .unwrap_or_default();
    let client = match reqwest::Client::builder()
        .timeout(Duration::from_secs(8))
        .connect_timeout(Duration::from_secs(5))
        .user_agent("jarvis-rs/0.1")
        .build()
    {
        Ok(client) => client,
        Err(err) => {
            return jobs
                .into_iter()
                .map(|job| ProviderModels {
                    provider: job.provider.as_str().to_string(),
                    label: label(job.provider).to_string(),
                    configured: job.configured,
                    key_source: job.key_source,
                    base_url: job.base_url,
                    models: Vec::new(),
                    error: Some(format!("HTTP-клиент: {err}")),
                })
                .collect();
        }
    };
    let requests = jobs.into_iter().map(|job| fetch_one(&client, job));
    futures_util::future::join_all(requests).await
}

async fn fetch_one(client: &reqwest::Client, job: Job) -> ProviderModels {
    let mut result = ProviderModels {
        provider: job.provider.as_str().to_string(),
        label: label(job.provider).to_string(),
        configured: job.configured,
        key_source: job.key_source.clone(),
        base_url: job.base_url.clone(),
        models: Vec::new(),
        error: None,
    };
    if !job.configured {
        if job.provider == LlmProvider::Custom && job.base_url.trim().is_empty() {
            result.error = Some("Укажите адрес подключения".to_string());
        }
        return result;
    }

    let timeout = if job.provider == LlmProvider::Ollama {
        Duration::from_millis(2500)
    } else {
        Duration::from_secs(8)
    };
    match tokio::time::timeout(
        timeout,
        fetch_models(client, job.provider, &job.base_url, &job.api_key),
    )
    .await
    {
        Ok(Ok(models)) => result.models = models,
        Ok(Err(err)) => result.error = Some(err),
        Err(_) => result.error = Some("Превышено время ожидания ответа API".to_string()),
    }
    result
}

async fn fetch_models(
    client: &reqwest::Client,
    provider: LlmProvider,
    base_url: &str,
    api_key: &str,
) -> Result<Vec<String>, String> {
    if provider == LlmProvider::Gemini
        && base_url
            .to_ascii_lowercase()
            .contains("generativelanguage.googleapis.com")
    {
        return fetch_gemini(client, api_key).await;
    }
    if provider == LlmProvider::Anthropic {
        return fetch_anthropic(client, base_url, api_key).await;
    }
    let url = models_url(provider, base_url);
    if url.is_empty() {
        return Err("Не задан адрес подключения".to_string());
    }
    let mut request = client.get(&url);
    if !api_key.trim().is_empty() {
        request = request.bearer_auth(api_key.trim());
    }
    let response = request.send().await.map_err(|err| format!("Сеть: {err}"))?;
    let status = response.status();
    if !status.is_success() {
        let text = response.text().await.unwrap_or_default();
        return Err(http_error(status.as_u16(), &text));
    }
    let value: Value = response
        .json()
        .await
        .map_err(|err| format!("Некорректный ответ API: {err}"))?;
    Ok(parse_model_ids(provider, &value))
}

async fn fetch_gemini(client: &reqwest::Client, api_key: &str) -> Result<Vec<String>, String> {
    if api_key.trim().is_empty() {
        return Err("Нужен GEMINI_API_KEY".to_string());
    }
    let url = "https://generativelanguage.googleapis.com/v1beta/models?pageSize=1000";
    let response = client
        .get(url)
        .header("x-goog-api-key", api_key.trim())
        .send()
        .await
        .map_err(|err| format!("Сеть: {err}"))?;
    let status = response.status();
    if !status.is_success() {
        let text = response.text().await.unwrap_or_default();
        return Err(http_error(status.as_u16(), &text));
    }
    let value: Value = response
        .json()
        .await
        .map_err(|err| format!("Некорректный ответ API: {err}"))?;
    Ok(parse_model_ids(LlmProvider::Gemini, &value))
}

async fn fetch_anthropic(
    client: &reqwest::Client,
    base_url: &str,
    api_key: &str,
) -> Result<Vec<String>, String> {
    if api_key.trim().is_empty() {
        return Err("Нужен ANTHROPIC_API_KEY".to_string());
    }
    let base = models_url(LlmProvider::Anthropic, base_url);
    if base.is_empty() {
        return Err("Не задан адрес подключения".to_string());
    }
    let mut models = Vec::new();
    let mut after_id: Option<String> = None;
    for _ in 0..10 {
        let mut url = format!("{base}?limit=100");
        if let Some(after) = &after_id {
            url.push_str(&format!("&after_id={}", urlencoding::encode(after)));
        }
        let response = client
            .get(&url)
            .header("x-api-key", api_key.trim())
            .header("anthropic-version", "2023-06-01")
            .send()
            .await
            .map_err(|err| format!("Сеть: {err}"))?;
        let status = response.status();
        if !status.is_success() {
            let text = response.text().await.unwrap_or_default();
            return Err(http_error(status.as_u16(), &text));
        }
        let value: Value = response
            .json()
            .await
            .map_err(|err| format!("Некорректный ответ API: {err}"))?;
        let page = parse_model_ids(LlmProvider::Anthropic, &value);
        let before = models.len();
        models.extend(page);
        models = dedupe(models);
        if models.len() == before || value["has_more"].as_bool() != Some(true) {
            break;
        }
        let Some(last) = value["last_id"].as_str().filter(|value| !value.is_empty()) else {
            break;
        };
        after_id = Some(last.to_string());
    }
    Ok(models)
}

fn http_error(status: u16, body: &str) -> String {
    if matches!(status, 401 | 403) {
        // Providers sometimes echo a masked fragment of the API key in auth
        // errors. Never forward that body to the UI or logs.
        return format!("HTTP {status}: ключ не принят провайдером");
    }
    let preview: String = body
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(240)
        .collect();
    if preview.is_empty() {
        format!("HTTP {status}")
    } else {
        format!("HTTP {status}: {preview}")
    }
}

fn dedupe(models: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    models
        .into_iter()
        .filter(|model| !model.is_empty() && seen.insert(model.clone()))
        .collect()
}

fn parse_model_ids(provider: LlmProvider, value: &Value) -> Vec<String> {
    let mut models = Vec::new();
    if provider == LlmProvider::Gemini
        && let Some(items) = value["models"].as_array()
    {
        for item in items {
            if let Some(methods) = item["supportedGenerationMethods"].as_array()
                && !methods.is_empty()
                && !methods
                    .iter()
                    .any(|method| method.as_str() == Some("generateContent"))
            {
                continue;
            }
            let raw = item["name"]
                .as_str()
                .or_else(|| item["id"].as_str())
                .unwrap_or("");
            let id = raw.strip_prefix("models/").unwrap_or(raw).trim();
            if !id.is_empty() {
                models.push(id.to_string());
            }
        }
        return dedupe(models);
    }
    let items = value["data"]
        .as_array()
        .or_else(|| value["models"].as_array())
        .or_else(|| value.as_array());
    if let Some(items) = items {
        for item in items {
            let raw = item
                .as_str()
                .or_else(|| item["id"].as_str())
                .or_else(|| item["name"].as_str())
                .unwrap_or("");
            let id = raw.strip_prefix("models/").unwrap_or(raw).trim();
            if !id.is_empty() {
                models.push(id.to_string());
            }
        }
    }
    dedupe(models)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn builds_provider_specific_model_urls() {
        assert_eq!(
            models_url(LlmProvider::Opencode, "https://opencode.ai/inference/go"),
            "https://opencode.ai/inference/go/openai/v1/models"
        );
        assert_eq!(
            models_url(LlmProvider::Openai, "https://api.openai.com/v1"),
            "https://api.openai.com/v1/models"
        );
        assert_eq!(
            models_url(LlmProvider::Openrouter, "https://openrouter.ai/api/v1"),
            "https://openrouter.ai/api/v1/models"
        );
        assert_eq!(
            models_url(LlmProvider::Anthropic, "https://api.anthropic.com"),
            "https://api.anthropic.com/v1/models"
        );
        assert_eq!(
            models_url(LlmProvider::Anthropic, "https://api.anthropic.com/v1"),
            "https://api.anthropic.com/v1/models"
        );
        assert_eq!(
            models_url(LlmProvider::Ollama, "http://localhost:11434/v1"),
            "http://localhost:11434/v1/models"
        );
    }

    #[test]
    fn parses_openai_and_gemini_model_lists() {
        let openai = json!({"data": [{"id": "gpt-4o"}, {"id": "gpt-4o-mini"}, {"id": "gpt-4o"}]});
        assert_eq!(
            parse_model_ids(LlmProvider::Openai, &openai),
            vec!["gpt-4o", "gpt-4o-mini"]
        );

        let openrouter =
            json!({"data": [{"id": "openai/gpt-4o"}, {"id": "anthropic/claude-sonnet"}]});
        assert_eq!(
            parse_model_ids(LlmProvider::Openrouter, &openrouter),
            vec!["openai/gpt-4o", "anthropic/claude-sonnet"]
        );

        let gemini = json!({"models": [
            {"name": "models/gemini-2.5-flash", "supportedGenerationMethods": ["generateContent"]},
            {"name": "models/text-embedding-004", "supportedGenerationMethods": ["embedContent"]},
            {"name": "models/gemini-2.5-pro"}
        ]});
        assert_eq!(
            parse_model_ids(LlmProvider::Gemini, &gemini),
            vec!["gemini-2.5-flash", "gemini-2.5-pro"]
        );
    }

    #[test]
    fn custom_local_endpoints_need_no_key() {
        assert!(is_local_url("http://localhost:1234/v1"));
        assert!(is_local_url("http://127.0.0.1:11434/v1"));
        assert!(!is_local_url("https://api.openai.com/v1"));
    }

    #[test]
    fn auth_errors_never_echo_provider_body() {
        let message = http_error(
            401,
            r#"{"error":{"message":"Incorrect API key provided: sk-test-secret"}}"#,
        );
        assert_eq!(message, "HTTP 401: ключ не принят провайдером");
        assert!(!message.contains("sk-test-secret"));
    }
}
