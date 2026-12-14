use super::{ChatCompletionRequest, LlmContentPart, LlmEvent, total_tokens};
use crate::{
    domain::{Role, ToolCall, ToolFunctionCall},
    error::AppError,
};
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::sync::mpsc;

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
            let Ok(val) = serde_json::from_str::<Value>(&body) else {
                let _ = tx
                    .send(Err(AppError::Upstream(
                        "unexpected upstream response".to_owned(),
                    )))
                    .await;
                return;
            };
            let mut text = String::new();
            let mut reasoning = String::new();
            let mut calls = Vec::new();
            let mut reasoning_items = Vec::new();
            if let Some(items) = val["output"].as_array() {
                for item in items {
                    match item["type"].as_str().unwrap_or("") {
                        "message" => {
                            if let Some(parts) = item["content"].as_array() {
                                for p in parts {
                                    if let Some(t) = p["text"].as_str() {
                                        text.push_str(t);
                                    }
                                }
                            }
                        }
                        "reasoning" => {
                            if let Some(summary) = item["summary"].as_array() {
                                for s in summary {
                                    if let Some(t) = s["text"].as_str() {
                                        reasoning.push_str(t);
                                    }
                                }
                            }
                            reasoning_items.push(clean_reasoning_item(item));
                        }
                        "function_call" => {
                            if let Some(tc) = parse_tool_call(item) {
                                calls.push(tc);
                            }
                        }
                        _ => {}
                    }
                }
            }
            if !text.is_empty() || !reasoning.is_empty() {
                let _ = tx
                    .send(Ok(LlmEvent::Delta {
                        content: text,
                        reasoning,
                    }))
                    .await;
            }
            if !calls.is_empty() {
                let _ = tx
                    .send(Ok(LlmEvent::ToolCalls {
                        calls,
                        reasoning_items,
                    }))
                    .await;
            }
            if let Some(tokens) = total_tokens(&val["usage"]) {
                let _ = tx.send(Ok(LlmEvent::Usage(tokens))).await;
            }
        });
        return Ok(rx);
    }

    let mut byte_stream = resp.bytes_stream();
    tokio::spawn(async move {
        let mut buffer = Vec::with_capacity(4096);
        let mut calls: Vec<ToolCall> = Vec::new();
        let mut reasoning_items: Vec<Value> = Vec::new();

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
                    if !calls.is_empty() {
                        let _ = tx
                            .send(Ok(LlmEvent::ToolCalls {
                                calls,
                                reasoning_items,
                            }))
                            .await;
                    }
                    return;
                }
                let Ok(ev) = serde_json::from_str::<Value>(data) else {
                    continue;
                };
                match ev["type"].as_str().unwrap_or("") {
                    "response.output_text.delta" => {
                        if let Some(d) = ev["delta"].as_str().filter(|s| !s.is_empty())
                            && tx
                                .send(Ok(LlmEvent::Delta {
                                    content: d.to_owned(),
                                    reasoning: String::new(),
                                }))
                                .await
                                .is_err()
                        {
                            return;
                        }
                    }
                    "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => {
                        if let Some(d) = ev["delta"].as_str().filter(|s| !s.is_empty())
                            && tx
                                .send(Ok(LlmEvent::Delta {
                                    content: String::new(),
                                    reasoning: d.to_owned(),
                                }))
                                .await
                                .is_err()
                        {
                            return;
                        }
                    }
                    "response.output_item.done" => {
                        let item = &ev["item"];
                        match item["type"].as_str().unwrap_or("") {
                            "function_call" => {
                                if let Some(tc) = parse_tool_call(item) {
                                    calls.push(tc);
                                }
                            }
                            "reasoning" => {
                                reasoning_items.push(clean_reasoning_item(item));
                            }
                            _ => {}
                        }
                    }
                    "response.completed" => {
                        if let Some(tokens) = total_tokens(&ev["response"]["usage"]) {
                            let _ = tx.send(Ok(LlmEvent::Usage(tokens))).await;
                        }
                        if let Some(out) = ev["response"]["output"].as_array() {
                            if calls.is_empty() {
                                for it in out {
                                    if it["type"] == "function_call"
                                        && let Some(tc) = parse_tool_call(it)
                                    {
                                        calls.push(tc);
                                    }
                                }
                            }
                            if reasoning_items.is_empty() {
                                for it in out {
                                    if it["type"] == "reasoning" {
                                        reasoning_items.push(clean_reasoning_item(it));
                                    }
                                }
                            }
                        }
                        if !calls.is_empty() {
                            let _ = tx
                                .send(Ok(LlmEvent::ToolCalls {
                                    calls,
                                    reasoning_items,
                                }))
                                .await;
                        }
                        return;
                    }
                    "response.failed" => {
                        let msg = ev["response"]["error"]["message"]
                            .as_str()
                            .unwrap_or("upstream response failed")
                            .to_owned();
                        let _ = tx.send(Err(AppError::Upstream(msg))).await;
                        return;
                    }
                    "error" => {
                        let msg = ev["error"]["message"]
                            .as_str()
                            .or_else(|| ev["message"].as_str())
                            .unwrap_or("upstream stream error")
                            .to_owned();
                        let _ = tx.send(Err(AppError::Upstream(msg))).await;
                        return;
                    }
                    _ => {}
                }
            }
        }

        if !calls.is_empty() {
            let _ = tx
                .send(Ok(LlmEvent::ToolCalls {
                    calls,
                    reasoning_items,
                }))
                .await;
        }
    });

    Ok(rx)
}

fn parse_tool_call(item: &Value) -> Option<ToolCall> {
    let name = item["name"].as_str()?.trim();
    if name.is_empty() {
        return None;
    }
    let call_id = item["call_id"]
        .as_str()
        .or_else(|| item["id"].as_str())
        .unwrap_or_default();
    let args = item["arguments"].as_str().unwrap_or("{}");
    Some(ToolCall {
        id: call_id.to_owned(),
        function: ToolFunctionCall {
            name: name.to_owned(),
            arguments: args.to_owned(),
        },
    })
}

fn clean_reasoning_item(item: &Value) -> Value {
    let mut out = json!({
        "type": "reasoning",
        "id": item["id"].as_str().unwrap_or_default(),
        "summary": item.get("summary").cloned().unwrap_or_else(|| json!([])),
    });
    if let Some(enc) = item.get("encrypted_content").filter(|v| !v.is_null()) {
        out["encrypted_content"] = enc.clone();
    }
    if let Some(cnt) = item.get("content").filter(|v| !v.is_null()) {
        out["content"] = cnt.clone();
    }
    out
}

pub(super) fn build_payload(req: &ChatCompletionRequest<'_>) -> Value {
    let effort = req.reasoning.map(str::trim).filter(|s| !s.is_empty());
    let include_reasoning = effort.is_some_and(|e| e != "none");

    let mut input = Vec::with_capacity(req.messages.len() + 2);
    for msg in req.messages {
        match msg.role {
            Role::System => {
                if !msg.text.is_empty() {
                    input.push(json!({ "role": "system", "content": msg.text }));
                }
            }
            Role::User => {
                if msg.parts.is_empty() {
                    input.push(json!({ "role": "user", "content": msg.text }));
                } else {
                    let parts: Vec<Value> = msg
                        .parts
                        .iter()
                        .map(|p| match p {
                            LlmContentPart::Text(t) => json!({ "type": "input_text", "text": t }),
                            LlmContentPart::ImageUrl(url) => json!({
                                "type": "input_image",
                                "image_url": url,
                                "detail": "auto"
                            }),
                        })
                        .collect();
                    input.push(json!({ "role": "user", "content": parts }));
                }
            }
            Role::Assistant => {
                if include_reasoning {
                    for ri in &msg.reasoning_items {
                        input.push(ri.clone());
                    }
                }
                if !msg.text.is_empty() {
                    input.push(json!({ "role": "assistant", "content": msg.text }));
                }
                for tc in &msg.tool_calls {
                    input.push(json!({
                        "type": "function_call",
                        "call_id": tc.id,
                        "name": tc.function.name,
                        "arguments": tc.function.arguments,
                    }));
                }
            }
            Role::Tool => {
                if let Some(call_id) = &msg.tool_call_id {
                    input.push(json!({
                        "type": "function_call_output",
                        "call_id": call_id,
                        "output": msg.text,
                    }));
                }
            }
        }
    }

    let mut body = json!({
        "model": req.model,
        "input": input,
        "store": false,
        "stream": true,
    });

    if let Some(sys) = req.system_prompt.filter(|s| !s.trim().is_empty()) {
        body["instructions"] = Value::String(sys.to_owned());
    }

    if let Some(eff) = effort {
        body["reasoning"] = json!({ "effort": eff });
        if include_reasoning {
            body["include"] = json!(["reasoning.encrypted_content"]);
        }
    }

    if !req.tools.is_empty() {
        let tools: Vec<Value> = req
            .tools
            .iter()
            .map(|t| {
                json!({
                    "type": "function",
                    "name": t.name,
                    "description": t.description,
                    "parameters": t.parameters,
                })
            })
            .collect();
        body["tools"] = Value::Array(tools);
    }

    body
}
