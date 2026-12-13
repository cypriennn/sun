use super::{McpHub, SessionKey, connect};
use crate::{auth::secure_url, config::McpServerConfig, error::AppError};
use openidconnect::url::Url;
use rmcp::transport::{
    AuthClient, AuthorizationManager, AuthorizationRequest, AuthorizationSession,
    StreamableHttpClientTransport, auth::AuthorizationMetadataSource,
};
use serde::Deserialize;
use std::time::{Duration, Instant};

pub(super) type OAuthClient = AuthClient<reqwest::Client>;

pub(super) struct Pending {
    browser: [u8; 32],
    state: String,
    expires: Instant,
    session: Option<AuthorizationSession>,
    return_to: String,
}

#[derive(Deserialize)]
pub struct Callback {
    state: String,
    code: Option<String>,
    iss: Option<String>,
}

impl McpHub {
    pub async fn oauth_connected(&self, user_id: &str, server: &McpServerConfig) -> bool {
        self.connections
            .lock()
            .await
            .oauth
            .contains_key(&SessionKey::new(user_id, server, None))
    }

    pub async fn start_oauth(
        &self,
        user_id: &str,
        server: &McpServerConfig,
        browser: [u8; 32],
        redirect: Url,
        return_to: String,
    ) -> Result<String, AppError> {
        let key = SessionKey::new(user_id, server, None);
        let session = tokio::time::timeout(Duration::from_secs(30), authorize(&key, redirect))
            .await
            .map_err(|_| {
                AppError::Upstream(format!("mcp '{}' OAuth discovery timed out", key.server))
            })??;
        let url = session.get_authorization_url().to_owned();
        let state = Url::parse(&url)
            .map_err(|_| AppError::Internal("invalid MCP authorization URL".to_owned()))?
            .query_pairs()
            .find_map(|(key, value)| (key == "state").then(|| value.into_owned()))
            .ok_or_else(|| AppError::Internal("missing MCP OAuth state".to_owned()))?;

        let now = Instant::now();
        let mut connections = self.connections.lock().await;
        connections.pending.retain(|_, p| p.expires > now);
        if connections.pending.len() >= 4096 && !connections.pending.contains_key(&key) {
            return Err(AppError::TooManyRequests(
                "too many pending MCP connections".to_owned(),
            ));
        }
        connections.pending.insert(
            key,
            Pending {
                browser,
                state,
                expires: now + Duration::from_secs(600),
                session: Some(session),
                return_to,
            },
        );
        Ok(url)
    }

    pub async fn finish_oauth(
        &self,
        user_id: &str,
        allowed_servers: &[McpServerConfig],
        browser: [u8; 32],
        callback: Callback,
    ) -> Result<String, AppError> {
        let invalid = || AppError::Unauthorized("MCP OAuth state is invalid or expired".to_owned());
        let (key, session, return_to) = {
            let mut connections = self.connections.lock().await;
            let now = Instant::now();
            let matched_key = allowed_servers
                .iter()
                .map(|srv| SessionKey::new(user_id, srv, None))
                .find(|candidate| {
                    connections.pending.get(candidate).is_some_and(|p| {
                        p.browser == browser && p.state == callback.state && p.expires > now
                    })
                })
                .ok_or_else(invalid)?;
            let pending = connections
                .pending
                .get_mut(&matched_key)
                .ok_or_else(invalid)?;
            (
                matched_key,
                pending.session.take().ok_or_else(invalid)?,
                pending.return_to.clone(),
            )
        };

        let exchange = async {
            let code = callback.code.ok_or_else(|| {
                AppError::Unauthorized("MCP OAuth authorization denied or missing code".to_owned())
            })?;
            session
                .handle_callback_with_issuer(&code, &callback.state, callback.iss.as_deref())
                .await
                .map_err(|_| AppError::Unauthorized("MCP OAuth code exchange failed".to_owned()))?;
            Ok::<_, AppError>(AuthClient::new(
                reqwest::Client::builder()
                    .redirect(reqwest::redirect::Policy::none())
                    .pool_max_idle_per_host(0)
                    .build()?,
                session.auth_manager,
            ))
        };
        let result = tokio::time::timeout(Duration::from_secs(15), exchange).await;

        let mut connections = self.connections.lock().await;
        // A disconnect, config reload, or newer attempt can invalidate the in-flight exchange.
        if !connections
            .pending
            .get(&key)
            .is_some_and(|p| p.state == callback.state)
        {
            return Err(invalid());
        }
        connections.pending.remove(&key);
        let client = result
            .map_err(|_| AppError::Upstream("MCP OAuth code exchange timed out".to_owned()))??;
        if let Some(session) = connections.sessions.remove(&key) {
            session.cancellation_token().cancel();
        }
        connections.oauth.insert(key, client);
        Ok(return_to)
    }

    pub async fn disconnect_oauth(&self, user_id: &str, server: &McpServerConfig) {
        let key = SessionKey::new(user_id, server, None);
        let mut connections = self.connections.lock().await;
        connections.pending.remove(&key);
        connections.oauth.remove(&key);
        if let Some(session) = connections.sessions.remove(&key) {
            session.cancellation_token().cancel();
        }
    }
}

async fn authorize(key: &SessionKey, redirect: Url) -> Result<AuthorizationSession, AppError> {
    let oauth = key
        .oauth
        .as_ref()
        .ok_or_else(|| AppError::NotFound("MCP OAuth is not configured".to_owned()))?;
    let failed = || AppError::Upstream(format!("mcp '{}' OAuth discovery failed", key.server));
    let issuer = Url::parse(&oauth.issuer_url).map_err(|_| failed())?;

    let mut request =
        AuthorizationRequest::new(redirect.to_string()).with_initial_scope_selection();
    if let Some(id) = &oauth.client_id {
        request = request.with_preregistered_client(id);
    } else {
        let document = redirect.join("client.json").map_err(|_| failed())?;
        request = request
            .with_client_metadata_url(document.as_str())
            .with_application_type("web");
    }
    if let Some(env) = &oauth.client_secret_env {
        let secret = std::env::var(env)
            .ok()
            .filter(|v| !v.is_empty())
            .ok_or_else(|| {
                AppError::Internal(format!(
                    "mcp '{}' OAuth client secret is not set",
                    key.server
                ))
            })?;
        request = request.with_client_secret(secret);
    }

    let mut manager = if oauth.allow_private_addresses {
        AuthorizationManager::new_allowing_private_addresses(key.url.as_str()).await
    } else {
        AuthorizationManager::new(key.url.as_str()).await
    }
    .map_err(|_| failed())?;
    let probe = connect(StreamableHttpClientTransport::from_config(
        key.transport_config(),
    ))
    .await;
    let challenge = probe
        .as_ref()
        .ok()
        .and_then(|r| r.as_ref().err())
        .and_then(|e| e.auth_challenge());
    let resolved = manager
        .resolve_metadata_from_challenge(challenge)
        .await
        .map_err(|error| {
            use rmcp::transport::AuthError;
            let detail = match error {
                AuthError::DiscoveryRequestFailed { .. } => {
                    "metadata request failed (check DNS, TLS, proxy and private address policy)"
                }
                AuthError::ProtectedResourceMetadataInvalid { .. } => {
                    "invalid protected resource metadata (check the public MCP URL)"
                }
                AuthError::AuthorizationServersUnavailable { .. } => {
                    "advertised authorization server unavailable (check issuer URL, DNS and proxy)"
                }
                AuthError::AuthorizationServerMismatch { .. }
                | AuthError::AuthorizationServerMissingIssuer { .. } => {
                    "invalid authorization server issuer"
                }
                _ => "could not resolve authorization metadata",
            };
            AppError::Upstream(format!(
                "mcp '{}' OAuth discovery failed: {detail}",
                key.server
            ))
        })?;
    let metadata = resolved.metadata;
    if oauth.client_id.is_none()
        && metadata
            .additional_fields
            .get("client_id_metadata_document_supported")
            .and_then(|value| value.as_bool())
            != Some(true)
    {
        return Err(AppError::Upstream(format!(
            "mcp '{}' OAuth issuer does not advertise client metadata support; configure a registered client_id",
            key.server
        )));
    }
    // Only use the configured issuer and its origin for a pre-registered client.
    let issuer_matches = metadata
        .issuer
        .as_deref()
        .and_then(|v| Url::parse(v).ok())
        .as_ref()
        == Some(&issuer);
    let trusted_endpoint =
        |raw: &str| Url::parse(raw).is_ok_and(|u| secure_url(&u) && u.origin() == issuer.origin());
    if resolved.source != AuthorizationMetadataSource::ProtectedResourceMetadata
        || !issuer_matches
        || !trusted_endpoint(&metadata.authorization_endpoint)
        || !trusted_endpoint(&metadata.token_endpoint)
    {
        return Err(AppError::Upstream(format!(
            "mcp '{}' OAuth metadata does not match the configured issuer",
            key.server
        )));
    }
    if !metadata
        .code_challenge_methods_supported
        .as_ref()
        .is_some_and(|methods| methods.iter().any(|m| m == "S256"))
    {
        return Err(AppError::Upstream(format!(
            "mcp '{}' OAuth provider must advertise S256 PKCE",
            key.server
        )));
    }
    manager.set_metadata(metadata);
    if !oauth.scopes.is_empty() {
        let defaults: Vec<&str> = oauth.scopes.iter().map(String::as_str).collect();
        request = request.with_scopes(manager.select_initial_scopes(&defaults).await);
    }
    AuthorizationSession::new(manager, request)
        .await
        .map_err(|_| {
            AppError::Upstream(format!(
                "mcp '{}' could not start OAuth authorization",
                key.server
            ))
        })
}
