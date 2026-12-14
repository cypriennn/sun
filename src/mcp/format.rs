use crate::error::AppError;
use rmcp::model::{CallToolResult, ContentBlock, JsonObject, ResourceContents};
use serde_json::{Value, json};

pub fn clean_bearer(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() {
        return None;
    }
    let stripped = if trimmed
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case("bearer "))
    {
        trimmed[7..].trim()
    } else {
        trimmed
    };
    (!stripped.is_empty()).then(|| stripped.to_owned())
}

pub(super) fn encode_tool_name(server: &str, tool: &str) -> String {
    let sanitize = |s: &str| -> String {
        s.chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect()
    };
    let candidate = format!("mcp__{}__{}", sanitize(server), sanitize(tool));
    if candidate.len() <= 64 {
        return candidate;
    }
    let mut hash: u32 = 0x811c_9dc5;
    for b in candidate.bytes() {
        hash ^= u32::from(b);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    format!("{}_{hash:08x}", &candidate[..55])
}

pub(super) fn normalize_schema(schema: &JsonObject) -> Value {
    let mut obj = schema.clone();
    if !obj.contains_key("type") {
        obj.insert("type".to_owned(), Value::String("object".to_owned()));
    }
    if obj.get("type").and_then(Value::as_str) == Some("object") && !obj.contains_key("properties")
    {
        obj.insert("properties".to_owned(), json!({}));
    }
    Value::Object(obj)
}

pub(super) fn parse_arguments(raw: &str) -> Result<JsonObject, AppError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(JsonObject::new());
    }
    match serde_json::from_str::<Value>(trimmed) {
        Ok(Value::Object(map)) => Ok(map),
        Ok(Value::Null) => Ok(JsonObject::new()),
        Ok(_) => Err(AppError::BadRequest(
            "tool arguments must be a JSON object".to_owned(),
        )),
        Err(e) => Err(AppError::BadRequest(format!(
            "invalid tool JSON arguments: {e}"
        ))),
    }
}

pub(super) fn format_tool_result(res: CallToolResult) -> String {
    let mut parts = Vec::new();
    for block in res.content {
        match block {
            ContentBlock::Text(t) => parts.push(t.text),
            ContentBlock::Resource(emb) => match emb.resource {
                ResourceContents::TextResourceContents { uri, text, .. } => {
                    parts.push(format!("[Resource {uri}]\n{text}"));
                }
                ResourceContents::BlobResourceContents { uri, mime_type, .. } => {
                    let mime = mime_type.unwrap_or_else(|| "application/octet-stream".to_owned());
                    parts.push(format!("[Binary resource {uri} ({mime})]"));
                }
                _ => {}
            },
            ContentBlock::ResourceLink(r) => {
                parts.push(format!("[Resource link: {} ({})]", r.name, r.uri));
            }
            ContentBlock::Image(img) => {
                parts.push(format!(
                    "[Image returned ({}, {} base64 chars)]",
                    img.mime_type,
                    img.data.len()
                ));
            }
            ContentBlock::Audio(aud) => {
                parts.push(format!("[Audio returned ({})]", aud.mime_type));
            }
            _ => {}
        }
    }

    if let Some(structured) = res.structured_content
        && !structured.is_null()
        && let Ok(serialized) = serde_json::to_string(&structured)
        && !parts.iter().any(|p| p.trim() == serialized)
    {
        parts.push(serialized);
    }

    let body = if parts.is_empty() {
        "ok".to_owned()
    } else {
        parts.join("\n\n")
    };

    if res.is_error == Some(true) {
        format!("Tool error:\n{body}")
    } else {
        body
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_openai_safe_names_and_strips_bearer_prefix() {
        let short = encode_tool_name("github", "issues.list");
        assert_eq!(short, "mcp__github__issues_list");

        let very_long = encode_tool_name(
            "observability-cluster",
            "query_prometheus_range_metrics_across_all_federated_namespaces_and_pods",
        );
        assert!(very_long.len() <= 64);
        assert!(
            very_long
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        );

        assert_eq!(
            clean_bearer(Some("Bearer my-secret-token")).as_deref(),
            Some("my-secret-token")
        );
        assert_eq!(
            clean_bearer(Some("  raw-token  ")).as_deref(),
            Some("raw-token")
        );
        assert!(clean_bearer(Some("   ")).is_none());
    }
}
