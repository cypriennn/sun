mod format;
mod oauth;

pub use format::clean_bearer;
pub use oauth::Callback;

use crate::{
    config::{McpOAuthConfig, McpServerConfig},
    domain::{ToolSpec, UserRuntime},
    error::AppError,
};
use format::{encode_tool_name, format_tool_result, normalize_schema, parse_arguments};
use futures_util::future::join_all;
use rmcp::{
    ClientLifecycleMode, ClientServiceExt, RoleClient,
    model::{
        CallToolRequestParams, ClientCapabilities, ClientConfig, Implementation, ProtocolVersion,
        Tool,
    },
    service::{ClientInitializeError, RunningService},
    transport::{
        StreamableHttpClientTransport,
        streamable_http_client::{StreamableHttpClient, StreamableHttpClientTransportConfig},
    },
};
use std::{collections::HashMap, sync::Arc, time::Duration};
use tokio::sync::Mutex;

type RunningClient = RunningService<RoleClient, ClientConfig>;

#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct SessionKey {
    user_id: String,
    pub(super) server: String,
    pub(super) url: String,
    pub(super) oauth: Option<McpOAuthConfig>,
    auth_key: Option<String>,
}

impl SessionKey {
    pub(super) fn new(user_id: &str, server: &McpServerConfig, auth_key: Option<String>) -> Self {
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

    pub(super) fn transport_config(&self) -> StreamableHttpClientTransportConfig {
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
        runtime: &UserRuntime,
    ) -> Result<(Vec<ToolSpec>, HashMap<String, McpRoute>), AppError> {
        if servers.is_empty() {
            return Ok((Vec::new(), HashMap::new()));
        }

        let tasks = servers.iter().map(|srv| {
            let auth = clean_bearer(runtime.mcp_auth_key(&srv.name));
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
                Ok::<_, AppError>(Some((key, srv, tools)))
            }
        });

        let results = join_all(tasks).await;
        let mut specs = Vec::new();
        let mut routes = HashMap::new();

        for item in results {
            let Some((key, srv, tools)) = item? else {
                continue;
            };
            for tool in tools.into_iter().filter(|tool| srv.allows_tool(tool)) {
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

pub(super) async fn connect<C: StreamableHttpClient>(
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
