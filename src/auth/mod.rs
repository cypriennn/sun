mod http;
#[cfg(test)]
mod tests;

pub use http::{check_origin, derive_user_id, secure_url, session_binding};

use crate::{
    config::{AuthConfig, Secrets},
    domain::UserContext,
    error::AppError,
};
use axum::http::HeaderMap;
use http::{
    OidcHttpClient, SESSION_COOKIE, STATE_COOKIE, binding, cookie, extract_cookie, extract_groups,
    now_seconds,
};
use openidconnect::{
    AccessTokenHash, AdditionalClaims, AuthenticationFlow, AuthorizationCode, Client, ClientId,
    ClientSecret, CsrfToken, EmptyExtraTokenFields, EndpointMaybeSet, EndpointNotSet, EndpointSet,
    IdToken, IdTokenFields, IssuerUrl, LogoutRequest, Nonce, OAuth2TokenResponse,
    PkceCodeChallenge, PkceCodeVerifier, ProviderMetadataWithLogout, RedirectUrl, Scope,
    StandardErrorResponse, StandardTokenResponse, TokenResponse,
    core::{
        CoreAuthDisplay, CoreAuthPrompt, CoreErrorResponseType, CoreGenderClaim, CoreJsonWebKey,
        CoreJweContentEncryptionAlgorithm, CoreJwsSigningAlgorithm, CoreResponseType,
        CoreRevocableToken, CoreRevocationErrorResponse, CoreTokenIntrospectionResponse,
        CoreTokenType,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    time::Duration,
};
use tokio::sync::Mutex;

const LOGIN_TTL: u64 = 600;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ExtraClaims {
    #[serde(flatten)]
    pub values: BTreeMap<String, Value>,
}

impl AdditionalClaims for ExtraClaims {}

type OidcIdToken = IdToken<
    ExtraClaims,
    CoreGenderClaim,
    CoreJweContentEncryptionAlgorithm,
    CoreJwsSigningAlgorithm,
>;

type OidcTokenResponse = StandardTokenResponse<
    IdTokenFields<
        ExtraClaims,
        EmptyExtraTokenFields,
        CoreGenderClaim,
        CoreJweContentEncryptionAlgorithm,
        CoreJwsSigningAlgorithm,
    >,
    CoreTokenType,
>;

type OidcClient = Client<
    ExtraClaims,
    CoreAuthDisplay,
    CoreGenderClaim,
    CoreJweContentEncryptionAlgorithm,
    CoreJsonWebKey,
    CoreAuthPrompt,
    StandardErrorResponse<CoreErrorResponseType>,
    OidcTokenResponse,
    CoreTokenIntrospectionResponse,
    CoreRevocableToken,
    CoreRevocationErrorResponse,
    EndpointSet,
    EndpointNotSet,
    EndpointNotSet,
    EndpointNotSet,
    EndpointMaybeSet,
    EndpointMaybeSet,
>;

struct PendingLogin {
    verifier: PkceCodeVerifier,
    nonce: Nonce,
    binding: [u8; 32],
    expires: u64,
}

pub(super) struct Session {
    pub(super) user: UserContext,
    pub(super) id_token: Option<OidcIdToken>,
    pub(super) binding: [u8; 32],
    pub(super) expires: u64,
}

pub struct AuthManager {
    http: OidcHttpClient,
    metadata: Mutex<Option<(String, u64, ProviderMetadataWithLogout)>>,
    logins: Mutex<HashMap<String, PendingLogin>>,
    pub(super) sessions: Mutex<HashMap<String, Session>>,
}

impl AuthManager {
    pub fn new() -> Result<Self, AppError> {
        Ok(Self {
            http: OidcHttpClient(
                reqwest::Client::builder()
                    .redirect(reqwest::redirect::Policy::none())
                    .timeout(Duration::from_secs(15))
                    .build()?,
            ),
            metadata: Mutex::new(None),
            logins: Mutex::new(HashMap::new()),
            sessions: Mutex::new(HashMap::new()),
        })
    }

    pub async fn invalidate(&self) {
        self.logins.lock().await.clear();
        self.sessions.lock().await.clear();
        *self.metadata.lock().await = None;
    }

    async fn metadata(&self, cfg: &AuthConfig) -> Result<ProviderMetadataWithLogout, AppError> {
        let issuer = cfg.issuer_url.as_deref().unwrap_or_default();
        let mut cache = self.metadata.lock().await;
        if let Some((_, _, metadata)) = cache
            .as_ref()
            .filter(|(url, exp, _)| url == issuer && *exp > now_seconds())
        {
            return Ok(metadata.clone());
        }
        let issuer_url = IssuerUrl::new(issuer.to_owned())
            .map_err(|_| AppError::BadRequest("invalid OIDC issuer URL".to_owned()))?;
        let metadata = ProviderMetadataWithLogout::discover_async(issuer_url, &self.http)
            .await
            .map_err(|_| AppError::Upstream("OIDC discovery failed".to_owned()))?;
        for endpoint in [
            Some(metadata.authorization_endpoint().url()),
            metadata.token_endpoint().map(|u| u.url()),
            metadata.userinfo_endpoint().map(|u| u.url()),
            Some(metadata.jwks_uri().url()),
        ]
        .into_iter()
        .flatten()
        {
            if !secure_url(endpoint) {
                return Err(AppError::Upstream(
                    "OIDC endpoints must use HTTPS (HTTP is allowed only on loopback)".to_owned(),
                ));
            }
        }
        *cache = Some((issuer.to_owned(), now_seconds() + 300, metadata.clone()));
        Ok(metadata)
    }

    async fn client(&self, cfg: &AuthConfig, secrets: &Secrets) -> Result<OidcClient, AppError> {
        let metadata = self.metadata(cfg).await?;
        let redirect = RedirectUrl::new(cfg.redirect_url.clone().unwrap_or_default())
            .map_err(|_| AppError::BadRequest("invalid OIDC redirect URL".to_owned()))?;
        Ok(OidcClient::from_provider_metadata(
            metadata,
            ClientId::new(cfg.client_id.clone().unwrap_or_default()),
            secrets.oidc_client_secret.clone().map(ClientSecret::new),
        )
        .set_redirect_uri(redirect))
    }

    pub async fn start_login(
        &self,
        cfg: &AuthConfig,
        secrets: &Secrets,
    ) -> Result<(String, String), AppError> {
        let client = self.client(cfg, secrets).await?;
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let mut request = client
            .authorize_url(
                AuthenticationFlow::<CoreResponseType>::AuthorizationCode,
                CsrfToken::new_random,
                Nonce::new_random,
            )
            .set_pkce_challenge(challenge);
        for scope in &cfg.scopes {
            if !scope.trim().is_empty() && scope != "openid" {
                request = request.add_scope(Scope::new(scope.clone()));
            }
        }
        let (url, state, nonce) = request.url();
        let mut logins = self.logins.lock().await;
        logins.retain(|_, p| p.expires > now_seconds());
        if logins.len() >= 4096 {
            return Err(AppError::TooManyRequests(
                "too many pending logins".to_owned(),
            ));
        }
        logins.insert(
            state.secret().clone(),
            PendingLogin {
                verifier,
                nonce,
                binding: binding(cfg),
                expires: now_seconds() + LOGIN_TTL,
            },
        );
        Ok((
            url.to_string(),
            cookie(cfg, STATE_COOKIE, state.secret(), LOGIN_TTL),
        ))
    }

    pub async fn finish_callback(
        &self,
        cfg: &AuthConfig,
        secrets: &Secrets,
        headers: &HeaderMap,
        code: &str,
        state: &str,
    ) -> Result<Vec<String>, AppError> {
        let supplied = extract_cookie(headers, STATE_COOKIE).unwrap_or_default();
        if supplied.is_empty()
            || Sha256::digest(supplied.as_bytes()) != Sha256::digest(state.as_bytes())
        {
            return Err(AppError::Unauthorized("OIDC state mismatch".to_owned()));
        }
        let pending = self
            .logins
            .lock()
            .await
            .remove(state)
            .filter(|p| p.expires > now_seconds() && p.binding == binding(cfg))
            .ok_or_else(|| {
                AppError::Unauthorized("OIDC login expired; please sign in again".to_owned())
            })?;
        let client = self.client(cfg, secrets).await?;
        let response = client
            .exchange_code(AuthorizationCode::new(code.to_owned()))
            .map_err(|_| AppError::Upstream("missing OIDC token endpoint".to_owned()))?
            .set_pkce_verifier(pending.verifier)
            .request_async(&self.http)
            .await
            .map_err(|_| AppError::Unauthorized("OIDC code exchange failed".to_owned()))?;
        let token = response.id_token().ok_or_else(|| {
            AppError::Unauthorized("provider did not return an ID token".to_owned())
        })?;
        let verifier = client.id_token_verifier();
        let claims = token
            .claims(&verifier, &pending.nonce)
            .map_err(|_| AppError::Unauthorized("invalid OIDC ID token".to_owned()))?;
        if let Some(expected) = claims.access_token_hash() {
            let actual = AccessTokenHash::from_token(
                response.access_token(),
                token
                    .signing_alg()
                    .map_err(|_| AppError::Unauthorized("invalid signing algorithm".to_owned()))?,
                token
                    .signing_key(&verifier)
                    .map_err(|_| AppError::Unauthorized("invalid signing key".to_owned()))?,
            )
            .map_err(|_| AppError::Unauthorized("invalid access token".to_owned()))?;
            if actual != *expected {
                return Err(AppError::Unauthorized(
                    "access token hash mismatch".to_owned(),
                ));
            }
        }
        let subject = claims.subject().clone();
        let mut groups = extract_groups(&claims.additional_claims().values, &cfg.groups_claim);
        if groups.is_none()
            && let Ok(request) =
                client.user_info(response.access_token().clone(), Some(subject.clone()))
        {
            let info = request
                .request_async::<ExtraClaims, _, CoreGenderClaim>(&self.http)
                .await
                .map_err(|_| {
                    AppError::Unauthorized("OIDC userinfo verification failed".to_owned())
                })?;
            groups = extract_groups(&info.additional_claims().values, &cfg.groups_claim);
        }
        let user = UserContext {
            user_id: derive_user_id(
                cfg.issuer_url.as_deref().unwrap_or_default(),
                subject.as_str(),
            ),
            groups: groups.unwrap_or_default(),
        };
        let expires = now_seconds().saturating_add(cfg.session_ttl_seconds);
        let sid = CsrfToken::new_random().secret().clone();
        let mut sessions = self.sessions.lock().await;
        sessions.retain(|_, s| s.expires > now_seconds());
        if sessions.len() >= 16_384 {
            return Err(AppError::TooManyRequests("too many sessions".to_owned()));
        }
        if let Some(old) = extract_cookie(headers, SESSION_COOKIE) {
            sessions.remove(old);
        }
        sessions.insert(
            sid.clone(),
            Session {
                user,
                id_token: Some(token.clone()),
                expires,
                binding: binding(cfg),
            },
        );
        Ok(vec![
            cookie(cfg, SESSION_COOKIE, &sid, cfg.session_ttl_seconds),
            cookie(cfg, STATE_COOKIE, "", 0),
        ])
    }

    pub async fn verify_session(
        &self,
        cfg: &AuthConfig,
        headers: &HeaderMap,
    ) -> Option<UserContext> {
        let sid = extract_cookie(headers, SESSION_COOKIE)?;
        let mut sessions = self.sessions.lock().await;
        let session = sessions.get(sid)?;
        if session.expires <= now_seconds() || session.binding != binding(cfg) {
            sessions.remove(sid);
            return None;
        }
        Some(session.user.clone())
    }

    pub async fn active_user(&self, cfg: &AuthConfig, user_id: &str) -> Option<UserContext> {
        let binding = binding(cfg);
        let now = now_seconds();
        let sessions = self.sessions.lock().await;
        let mut matching = sessions
            .values()
            .filter(|s| s.user.user_id == user_id && s.binding == binding && s.expires > now);
        let user = &matching.next()?.user;
        // Do not choose between sessions with conflicting group claims.
        matching
            .all(|s| s.user.groups == user.groups)
            .then(|| user.clone())
    }

    pub async fn logout(
        &self,
        cfg: &AuthConfig,
        headers: &HeaderMap,
    ) -> (Vec<String>, Option<String>) {
        let id_token = if let Some(sid) = extract_cookie(headers, SESSION_COOKIE) {
            self.sessions
                .lock()
                .await
                .remove(sid)
                .filter(|session| session.binding == binding(cfg))
                .and_then(|session| session.id_token)
        } else {
            None
        };
        let end_session = if cfg.enabled {
            self.metadata(cfg)
                .await
                .ok()
                .and_then(|meta| meta.additional_metadata().end_session_endpoint.clone())
                .filter(|url| secure_url(url.url()))
                .map(|endpoint| {
                    let mut request = LogoutRequest::from(endpoint);
                    if let Some(token) = id_token.as_ref() {
                        request = request.set_id_token_hint(token);
                    }
                    if let Some(client_id) = cfg.client_id.as_deref().filter(|id| !id.is_empty()) {
                        request = request.set_client_id(ClientId::new(client_id.to_owned()));
                    }
                    request.http_get_url().to_string()
                })
        } else {
            None
        };
        (
            vec![
                cookie(cfg, SESSION_COOKIE, "", 0),
                cookie(cfg, STATE_COOKIE, "", 0),
            ],
            end_session,
        )
    }
}
