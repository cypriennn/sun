mod completions;
mod responses;

use crate::{
    domain::{Role, ToolCall, ToolSpec},
    error::AppError,
};
use http::StatusCode;
use reqwest::Client;
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::HashSet,
    sync::{Arc, RwLock},
    time::Duration,
};
use tokio::sync::mpsc;

#[derive(Clone, Debug)]
pub struct LlmClient {
    http: Client,
    chat_completions_only: Arc<RwLock<HashSet<String>>>,
}

#[derive(Clone, Debug)]
pub enum LlmContentPart {
    Text(String),
    ImageUrl(String),
}

#[derive(Clone, Debug)]
pub struct PreparedMessage {
    pub role: Role,
    pub text: String,
    pub parts: Vec<LlmContentPart>,
    pub reasoning_items: Vec<Value>,
    pub tool_calls: Vec<ToolCall>,
    pub tool_call_id: Option<String>,
}

#[derive(Clone, Debug)]
pub enum LlmEvent {
    Delta {
        content: String,
        reasoning: String,
    },
    ToolCalls {
        calls: Vec<ToolCall>,
        reasoning_items: Vec<Value>,
    },
    Usage(u64),
}

pub struct ChatCompletionRequest<'a> {
    pub base_url: &'a str,
    pub api_key: Option<&'a str>,
    pub model: &'a str,
    pub reasoning: Option<&'a str>,
    pub system_prompt: Option<&'a str>,
    pub messages: &'a [PreparedMessage],
    pub tools: &'a [ToolSpec],
    pub timeout: Option<Duration>,
}

#[derive(Deserialize)]
struct ModelsResponse {
    data: Vec<ModelEntry>,
}

#[derive(Deserialize)]
struct ModelEntry {
    id: String,
}

#[derive(Deserialize)]
struct ApiErrorEnvelope {
    error: Option<ApiErrorPayload>,
}

#[derive(Deserialize)]
pub(super) struct ApiErrorPayload {
    pub(super) message: Option<String>,
}

impl LlmClient {
    pub fn new() -> Result<Self, AppError> {
        let http = Client::builder()
            .tcp_nodelay(true)
            .connect_timeout(Duration::from_secs(15))
            .build()?;
        Ok(Self {
            http,
            chat_completions_only: Arc::new(RwLock::new(HashSet::new())),
        })
    }

    pub async fn discover_models(
        &self,
        base_url: &str,
        api_key: Option<&str>,
    ) -> Result<Vec<String>, AppError> {
        let url = format!("{}/models", base_url.trim_end_matches('/'));
        let mut req = self.http.get(url).timeout(Duration::from_secs(15));
        if let Some(key) = api_key {
            req = req.bearer_auth(key);
        }
        let resp = req.send().await?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            return Err(AppError::Upstream(format!(
                "model discovery failed ({status}): {}",
                extract_api_error(&body)
            )));
        }
        let parsed: ModelsResponse = resp.json().await?;
        let mut ids: Vec<String> = parsed
            .data
            .into_iter()
            .map(|m| m.id)
            .filter(|id| !id.trim().is_empty())
            .collect();
        ids.sort();
        ids.dedup();
        Ok(ids)
    }

    pub async fn stream_chat(
        &self,
        req_params: ChatCompletionRequest<'_>,
    ) -> Result<mpsc::Receiver<Result<LlmEvent, AppError>>, AppError> {
        let base = req_params.base_url.trim_end_matches('/');
        let force_chat = self
            .chat_completions_only
            .read()
            .map(|set| set.contains(base))
            .unwrap_or(false);

        if !force_chat {
            let responses_url = format!("{base}/responses");
            let responses_payload = responses::build_payload(&req_params);
            let mut req = self.http.post(&responses_url).json(&responses_payload);
            if let Some(timeout) = req_params.timeout {
                req = req.timeout(timeout);
            }
            if let Some(key) = req_params.api_key {
                req = req.bearer_auth(key);
            }
            let resp = req.send().await?;
            let status = resp.status();
            if status.is_success() {
                return responses::spawn_reader(resp).await;
            }
            if matches!(
                status,
                StatusCode::NOT_FOUND
                    | StatusCode::METHOD_NOT_ALLOWED
                    | StatusCode::NOT_IMPLEMENTED
            ) {
                if let Ok(mut set) = self.chat_completions_only.write() {
                    set.insert(base.to_owned());
                }
            } else {
                let body = resp.text().await.unwrap_or_default();
                return Err(AppError::Upstream(format!(
                    "upstream error ({status}): {}",
                    extract_api_error(&body)
                )));
            }
        }

        let chat_url = format!("{base}/chat/completions");
        let chat_payload = completions::build_payload(&req_params);
        let mut req = self.http.post(chat_url).json(&chat_payload);
        if let Some(timeout) = req_params.timeout {
            req = req.timeout(timeout);
        }
        if let Some(key) = req_params.api_key {
            req = req.bearer_auth(key);
        }
        let resp = req.send().await?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            return Err(AppError::Upstream(format!(
                "upstream error ({status}): {}",
                extract_api_error(&body)
            )));
        }
        completions::spawn_reader(resp).await
    }
}

fn extract_api_error(body: &str) -> String {
    if let Ok(parsed) = serde_json::from_str::<ApiErrorEnvelope>(body)
        && let Some(msg) = parsed.error.and_then(|e| e.message)
    {
        return msg;
    }
    let trimmed = body.trim();
    if trimmed.is_empty() {
        "empty error body".to_owned()
    } else {
        trimmed.chars().take(300).collect()
    }
}

pub(super) fn total_tokens(usage: &Value) -> Option<u64> {
    usage["total_tokens"].as_u64().or_else(|| {
        let input = usage["input_tokens"]
            .as_u64()
            .or_else(|| usage["prompt_tokens"].as_u64())?;
        let output = usage["output_tokens"]
            .as_u64()
            .or_else(|| usage["completion_tokens"].as_u64())?;
        Some(input.saturating_add(output))
    })
}

#[cfg(test)]
mod usage_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_responses_and_chat_completions_usage_without_estimating_tokens() {
        assert_eq!(total_tokens(&json!({"total_tokens": 123})), Some(123));
        assert_eq!(
            total_tokens(&json!({"input_tokens": 90, "output_tokens": 20})),
            Some(110)
        );
        assert_eq!(
            total_tokens(&json!({"prompt_tokens": 40, "completion_tokens": 10})),
            Some(50)
        );
        assert_eq!(total_tokens(&json!({"total_tokens": 0})), Some(0));
        assert_eq!(total_tokens(&Value::Null), None);
        assert_eq!(total_tokens(&json!({"input_tokens": 90})), None);
    }
}
