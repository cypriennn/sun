use super::{
    ApiErrorPayload, ChatCompletionRequest, LlmContentPart, LlmEvent, PreparedMessage, total_tokens,
};
use crate::{
    domain::{Role, ToolCall, ToolFunctionCall},
    error::AppError,
};
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use tokio::sync::mpsc;

#[derive(Deserialize)]
struct StreamEnvelope {
    #[serde(default)]
    choices: Vec<StreamChoice>,
    #[serde(default)]
    error: Option<ApiErrorPayload>,
    #[serde(default)]
    usage: Option<Value>,
}

#[derive(Deserialize)]
struct StreamChoice {
    #[serde(default)]
    delta: StreamDelta,
}

#[derive(Default, Deserialize)]
struct StreamDelta {
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    reasoning_content: Option<String>,
    #[serde(default)]
    reasoning: Option<String>,
    #[serde(default)]
    tool_calls: Vec<StreamToolCallDelta>,
}

#[derive(Deserialize)]
struct StreamToolCallDelta {
    #[serde(default)]
    index: usize,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    function: Option<StreamFunctionDelta>,
}

#[derive(Deserialize)]
struct StreamFunctionDelta {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    arguments: Option<String>,
}

#[derive(Default)]
struct PartialToolCall {
    id: String,
    name: String,
    arguments: String,
}

pub(super) async fn spawn_reader(
    resp: reqwest::Response,
) -> Result<mpsc::Receiver<Result<LlmEvent, AppError>>, AppError> {
    let content_type = resp
        .headers()
        .get(http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();

    let (tx, rx) = mpsc::channel(64);

    if !content_type.contains("text/event-stream") {
        let body = resp.text().await?;
        tokio::spawn(async move {
            if let Ok(val) = serde_json::from_str::<Value>(&body) {
                let msg = &val["choices"][0]["message"];
                let content = msg["content"].as_str().unwrap_or_default().to_owned();
                let reasoning = msg["reasoning_content"]
                    .as_str()
                    .or_else(|| msg["reasoning"].as_str())
                    .unwrap_or_default()
                    .to_owned();
                if !content.is_empty() || !reasoning.is_empty() {
                    let _ = tx.send(Ok(LlmEvent::Delta { content, reasoning })).await;
                }
                if let Some(tokens) = total_tokens(&val["usage"]) {
                    let _ = tx.send(Ok(LlmEvent::Usage(tokens))).await;
                }
            } else {
                let _ = tx
                    .send(Err(AppError::Upstream(
                        "unexpected upstream response".to_owned(),
                    )))
                    .await;
            }
        });
        return Ok(rx);
    }

    let mut byte_stream = resp.bytes_stream();
    tokio::spawn(async move {
        let mut buffer = Vec::with_capacity(4096);
        let mut tool_calls: BTreeMap<usize, PartialToolCall> = BTreeMap::new();

        while let Some(item) = byte_stream.next().await {
            let chunk = match item {
                Ok(c) => c,
                Err(e) => {
                    let _ = tx.send(Err(AppError::Upstream(e.to_string()))).await;
                    return;
                }
            };
            buffer.extend_from_slice(&chunk);

            while let Some(pos) = buffer.iter().position(|&b| b == b'\n') {
                let mut line_bytes: Vec<u8> = buffer.drain(..=pos).collect();
                while matches!(line_bytes.last(), Some(b'\n' | b'\r')) {
                    line_bytes.pop();
                }
                if line_bytes.is_empty() {
                    continue;
                }
                let line = String::from_utf8_lossy(&line_bytes);
                let Some(data) = line.strip_prefix("data:").map(str::trim_start) else {
                    continue;
                };
                if data == "[DONE]" {
                    flush_tool_calls(&tx, &mut tool_calls).await;
                    return;
                }
                if let Ok(env) = serde_json::from_str::<StreamEnvelope>(data) {
                    if let Some(tokens) = env.usage.as_ref().and_then(total_tokens) {
                        let _ = tx.send(Ok(LlmEvent::Usage(tokens))).await;
                    }
                    if let Some(err) = env.error.and_then(|e| e.message) {
                        let _ = tx.send(Err(AppError::Upstream(err))).await;
                        return;
                    }
                    for choice in env.choices {
                        let content = choice.delta.content.unwrap_or_default();
                        let reasoning = choice
                            .delta
                            .reasoning_content
                            .or(choice.delta.reasoning)
                            .unwrap_or_default();
                        if (!content.is_empty() || !reasoning.is_empty())
                            && tx
                                .send(Ok(LlmEvent::Delta { content, reasoning }))
                                .await
                                .is_err()
                        {
                            return;
                        }
                        for tc in choice.delta.tool_calls {
                            let entry = tool_calls.entry(tc.index).or_default();
                            if let Some(id) = tc.id {
                                entry.id = id;
                            }
                            if let Some(func) = tc.function {
                                if let Some(name) = func.name {
                                    entry.name.push_str(&name);
                                }
                                if let Some(args) = func.arguments {
                                    entry.arguments.push_str(&args);
                                }
                            }
                        }
                    }
                }
            }
        }

        flush_tool_calls(&tx, &mut tool_calls).await;
    });

    Ok(rx)
}

async fn flush_tool_calls(
    tx: &mpsc::Sender<Result<LlmEvent, AppError>>,
    partial: &mut BTreeMap<usize, PartialToolCall>,
) {
    if partial.is_empty() {
        return;
    }
    let calls: Vec<ToolCall> = std::mem::take(partial)
        .into_values()
        .filter(|c| !c.name.is_empty())
        .map(|c| ToolCall {
            id: c.id,
            function: ToolFunctionCall {
                name: c.name,
                arguments: c.arguments,
            },
        })
        .collect();
    if !calls.is_empty() {
        let _ = tx
            .send(Ok(LlmEvent::ToolCalls {
                calls,
                reasoning_items: Vec::new(),
            }))
            .await;
    }
}

pub(super) fn build_payload(req: &ChatCompletionRequest<'_>) -> Value {
    let mut messages = Vec::with_capacity(req.messages.len() + 1);
    if let Some(sys) = req.system_prompt.filter(|s| !s.trim().is_empty()) {
        messages.push(json!({ "role": "system", "content": sys }));
    }
    for msg in req.messages {
        messages.push(serialize_message(msg));
    }

    let mut body = json!({
        "model": req.model,
        "messages": messages,
        "stream": true,
        "stream_options": { "include_usage": true },
    });

    if let Some(effort) = req.reasoning.filter(|s| !s.trim().is_empty()) {
        body["reasoning_effort"] = Value::String(effort.to_owned());
    }

    if !req.tools.is_empty() {
        let tools: Vec<Value> = req
            .tools
            .iter()
            .map(|t| {
                json!({
                    "type": "function",
                    "function": {
                        "name": t.name,
                        "description": t.description,
                        "parameters": t.parameters,
                    }
                })
            })
            .collect();
        body["tools"] = Value::Array(tools);
    }

    body
}

fn serialize_message(msg: &PreparedMessage) -> Value {
    let role = match msg.role {
        Role::System => "system",
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::Tool => "tool",
    };

    let content_val = if msg.parts.is_empty() {
        if msg.role == Role::Assistant && msg.text.is_empty() && !msg.tool_calls.is_empty() {
            Value::Null
        } else {
            Value::String(msg.text.clone())
        }
    } else {
        let parts: Vec<Value> = msg
            .parts
            .iter()
            .map(|p| match p {
                LlmContentPart::Text(t) => json!({ "type": "text", "text": t }),
                LlmContentPart::ImageUrl(url) => {
                    json!({ "type": "image_url", "image_url": { "url": url } })
                }
            })
            .collect();
        Value::Array(parts)
    };

    let mut obj = json!({ "role": role, "content": content_val });

    if !msg.tool_calls.is_empty() {
        let calls: Vec<Value> = msg
            .tool_calls
            .iter()
            .map(|tc| {
                json!({
                    "id": tc.id,
                    "type": "function",
                    "function": {
                        "name": tc.function.name,
                        "arguments": tc.function.arguments,
                    }
                })
            })
            .collect();
        obj["tool_calls"] = Value::Array(calls);
    }

    if let Some(call_id) = &msg.tool_call_id {
        obj["tool_call_id"] = Value::String(call_id.clone());
    }

    obj
}
