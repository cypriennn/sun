use crate::{
    config::{McpOAuthConfig, McpServerConfig},
    domain::{ToolSpec, UserState},
    error::AppError,
};
use futures_util::future::join_all;
use rmcp::{
    ClientLifecycleMode, ClientServiceExt, RoleClient,
    model::{
        CallToolRequestParams, CallToolResult, ClientCapabilities, ClientConfig, ContentBlock,
        Implementation, JsonObject, ProtocolVersion, ResourceContents, Tool,
    },
    service::{ClientInitializeError, RunningService},
    transport::{
        StreamableHttpClientTransport,
        streamable_http_client::{StreamableHttpClient, StreamableHttpClientTransportConfig},
    },
};
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Arc, time::Duration};
use tokio::sync::Mutex;

mod oauth;
pub use oauth::Callback;

type RunningClient = RunningService<RoleClient, ClientConfig>;

#[derive(Clone, PartialEq, Eq, Hash)]
struct SessionKey {
    user_id: String,
    server: String,
    url: String,
    oauth: Option<McpOAuthConfig>,
    auth_key: Option<String>,
}

impl SessionKey {
    fn new(user_id: &str, server: &McpServerConfig, auth_key: Option<String>) -> Self {
        Self {
            user_id: user_id.to_owned(),
            server: server.name.clone(),
            url: server.url.trim().to_owned(),
            oauth: server.oauth.clone(),
            auth_key,
        }
    }

    fn uses_oauth(&self) -> bool {
        self.oauth.is_some() && self.auth_key.is_none()
    }

    fn configured_in(&self, servers: &[McpServerConfig]) -> bool {
        servers
            .iter()
            .any(|s| s.name == self.server && s.url.trim() == self.url && s.oauth == self.oauth)
    }

    fn reconnect_error(&self) -> AppError {
        AppError::Upstream(format!(
            "Connect or reconnect MCP server '{}' with OAuth in Runtime → MCP",
            self.server
        ))
    }

    fn transport_config(&self) -> StreamableHttpClientTransportConfig {
        let mut config = StreamableHttpClientTransportConfig::with_uri(self.url.as_str());
        config.allow_stateless = true;
        config.reinit_on_expired_session = true;
        if let Some(token) = &self.auth_key {
            config = config.auth_header(token.as_str());
        }
        config
    }
}

pub struct McpRoute {
    key: SessionKey,
    tool_name: String,
}

#[derive(Default)]
struct Connections {
    sessions: HashMap<SessionKey, Arc<RunningClient>>,
    oauth: HashMap<SessionKey, oauth::OAuthClient>,
    pending: HashMap<SessionKey, oauth::Pending>,
}

#[derive(Default)]
pub struct McpHub {
    connections: Mutex<Connections>,
}

impl McpHub {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn evict_server(&self, user_id: &str, server_name: &str) {
        self.connections
            .lock()
            .await
            .sessions
            .retain(|k, _| k.user_id != user_id || k.server != server_name);
    }

    pub async fn prune_stale(&self, servers: &[McpServerConfig], auth_changed: bool) {
        let mut connections = self.connections.lock().await;
        connections.sessions.retain(|k, svc| {
            !svc.is_closed() && k.configured_in(servers) && !(auth_changed && k.uses_oauth())
        });
        connections
            .oauth
            .retain(|k, _| !auth_changed && k.configured_in(servers));
        connections
            .pending
            .retain(|k, _| !auth_changed && k.configured_in(servers));
    }

    async fn get_or_connect(&self, key: &SessionKey) -> Result<Arc<RunningClient>, AppError> {
        let oauth = {
            let mut connections = self.connections.lock().await;
            if let Some(existing) = connections.sessions.get(key) {
                if !existing.is_closed() {
                    return Ok(Arc::clone(existing));
                }
                connections.sessions.remove(key);
            }
            if key.uses_oauth() {
                let Some(client) = connections.oauth.get(key) else {
                    return Err(key.reconnect_error());
                };
                Some(client.clone())
            } else {
                None
            }
        };

        let config = key.transport_config();
        let result = if let Some(client) = &oauth {
            connect(StreamableHttpClientTransport::with_client(
                client.clone(),
                config,
            ))
            .await
        } else {
            connect(StreamableHttpClientTransport::from_config(config)).await
        };
        let connected = result
            .map_err(|_| {
                AppError::Upstream(format!("mcp connection to '{}' timed out", key.server))
            })?
            .map_err(|e| {
                if key.uses_oauth()
                    && (e.auth_challenge().is_some() || e.is_authorization_required())
                {
                    key.reconnect_error()
                } else {
                    mcp_error(key, "init", &e)
                }
            })?;
        let mut connections = self.connections.lock().await;
        if let Some(client) = oauth
            && !matches!(connections.oauth.get(key), Some(current)
                if Arc::ptr_eq(&client.auth_manager, &current.auth_manager))
        {
            return Err(key.reconnect_error());
        }
        let connected = Arc::new(connected);
        connections.sessions.insert(key.clone(), connected.clone());
        Ok(connected)
    }

    async fn remove_exact(&self, key: &SessionKey) {
        self.connections.lock().await.sessions.remove(key);
    }

    async fn call_with_retry<T, F, Fut, E>(
        &self,
        key: &SessionKey,
        op_name: &str,
        timeout: Duration,
        mut op: F,
    ) -> Result<T, AppError>
    where
        F: FnMut(Arc<RunningClient>) -> Fut,
        Fut: std::future::Future<Output = Result<T, E>>,
        E: std::fmt::Display,
    {
        for attempt in 0..2 {
            let client = self.get_or_connect(key).await?;
            match tokio::time::timeout(timeout, op(client)).await {
                Ok(Ok(val)) => return Ok(val),
                Ok(Err(_)) if attempt == 0 => self.remove_exact(key).await,
                Ok(Err(e)) => {
                    self.remove_exact(key).await;
                    return Err(mcp_error(key, op_name, &e));
                }
                Err(_) => {
                    self.remove_exact(key).await;
                    return Err(AppError::Upstream(format!(
                        "mcp '{}' {op_name} timed out",
                        key.server
                    )));
                }
            }
        }
        Err(AppError::Upstream(format!(
            "mcp '{}' {op_name} failed",
            key.server
        )))
    }

    async fn list_tools_for_server(&self, key: &SessionKey) -> Result<Vec<Tool>, AppError> {
        self.call_with_retry(key, "list_tools", Duration::from_secs(15), |c| async move {
            c.list_all_tools().await
        })
        .await
    }

    pub async fn discover_tools(
        &self,
        user_id: &str,
        servers: &[McpServerConfig],
        user_state: &UserState,
    ) -> Result<(Vec<ToolSpec>, HashMap<String, McpRoute>), AppError> {
        if servers.is_empty() {
            return Ok((Vec::new(), HashMap::new()));
        }

        let tasks = servers.iter().map(|srv| {
            let auth = user_state
                .mcp
                .get(&srv.name)
                .and_then(|s| clean_bearer(s.auth_key.as_deref()));
            async move {
                let connected = srv.oauth.is_some() && self.oauth_connected(user_id, srv).await;
                let key = if connected {
                    SessionKey::new(user_id, srv, None)
                } else {
                    SessionKey::new(user_id, srv, auth)
                };
                if key.uses_oauth() && !connected {
                    return Ok(None);
                }
                let tools = self.list_tools_for_server(&key).await?;
                Ok::<_, AppError>(Some((key, tools)))
            }
        });

        let results = join_all(tasks).await;
        let mut specs = Vec::new();
        let mut routes = HashMap::new();

        for item in results {
            let Some((key, tools)) = item? else { continue };
            for tool in tools {
                let fn_name = encode_tool_name(&key.server, &tool.name);
                let desc = match tool.description.as_deref().filter(|d| !d.trim().is_empty()) {
                    Some(d) => format!("[MCP: {}] {d}", key.server),
                    None => format!("[MCP: {}] {}", key.server, tool.name),
                };
                let parameters = normalize_schema(&tool.input_schema);
                routes.insert(
                    fn_name.clone(),
                    McpRoute {
                        key: key.clone(),
                        tool_name: tool.name.into_owned(),
                    },
                );
                specs.push(ToolSpec {
                    name: fn_name,
                    description: desc,
                    parameters,
                });
            }
        }

        Ok((specs, routes))
    }

    pub async fn execute_tool(
        &self,
        route: &McpRoute,
        raw_arguments: &str,
    ) -> Result<String, AppError> {
        let args = parse_arguments(raw_arguments)?;
        let tool_name = route.tool_name.clone();
        let res = self
            .call_with_retry(&route.key, &tool_name, Duration::from_secs(60), |c| {
                let params =
                    CallToolRequestParams::new(tool_name.clone()).with_arguments(args.clone());
                async move { c.call_tool(params).await }
            })
            .await?;
        Ok(format_tool_result(res))
    }
}

async fn connect<C: StreamableHttpClient>(
    transport: StreamableHttpClientTransport<C>,
) -> Result<Result<RunningClient, ClientInitializeError>, tokio::time::error::Elapsed> {
    let client = ClientConfig::new(
        ClientCapabilities::default(),
        Implementation::new(env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION")),
    );
    tokio::time::timeout(
        Duration::from_secs(15),
        client.serve_with_lifecycle(
            transport,
            ClientLifecycleMode::Auto {
                preferred_versions: vec![ProtocolVersion::V_2026_07_28],
                legacy_version: Some(ProtocolVersion::V_2025_11_25),
            },
        ),
    )
    .await
}

fn mcp_error(key: &SessionKey, op: &str, error: &impl std::fmt::Display) -> AppError {
    if key.uses_oauth() {
        AppError::Upstream(format!("mcp '{}' {op} failed", key.server))
    } else {
        AppError::Upstream(format!("mcp '{}' {op} failed: {error}", key.server))
    }
}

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

pub fn encode_tool_name(server: &str, tool: &str) -> String {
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

fn normalize_schema(schema: &JsonObject) -> Value {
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

fn parse_arguments(raw: &str) -> Result<JsonObject, AppError> {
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

fn format_tool_result(res: CallToolResult) -> String {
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
