use crate::{config::AuthConfig, error::AppError, storage::now_millis};
use axum::http::{HeaderMap, header};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use openidconnect::{AsyncHttpClient, HttpRequest, HttpResponse};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, future::Future, pin::Pin};

pub(super) const SESSION_COOKIE: &str = "sun_session";
pub(super) const STATE_COOKIE: &str = "sun_oidc_state";

#[derive(Clone)]
pub(super) struct OidcHttpClient(pub(super) reqwest::Client);

impl<'c> AsyncHttpClient<'c> for OidcHttpClient {
    type Error = AppError;
    type Future = Pin<Box<dyn Future<Output = Result<HttpResponse, Self::Error>> + Send + 'c>>;

    fn call(&'c self, req: HttpRequest) -> Self::Future {
        Box::pin(async move {
            let (parts, body) = req.into_parts();
            let url = openidconnect::url::Url::parse(&parts.uri.to_string())
                .map_err(|_| AppError::Upstream("invalid OIDC endpoint URL".to_owned()))?;
            if !secure_url(&url) {
                return Err(AppError::Upstream(
                    "insecure OIDC endpoint rejected".to_owned(),
                ));
            }
            let mut response = self
                .0
                .request(parts.method, parts.uri.to_string())
                .headers(parts.headers)
                .body(body)
                .send()
                .await?;
            let mut builder = openidconnect::http::Response::builder().status(response.status());
            for (name, value) in response.headers() {
                builder = builder.header(name, value);
            }
            let mut bytes = Vec::new();
            while let Some(chunk) = response.chunk().await? {
                if bytes.len().saturating_add(chunk.len()) > 1_048_576 {
                    return Err(AppError::Upstream("OIDC response is too large".to_owned()));
                }
                bytes.extend_from_slice(&chunk);
            }
            builder
                .body(bytes)
                .map_err(|e| AppError::Internal(e.to_string()))
        })
    }
}

pub fn derive_user_id(issuer: &str, subject: &str) -> String {
    let mut hash = Sha256::new();
    hash.update(issuer.as_bytes());
    hash.update([0]);
    hash.update(subject.as_bytes());
    format!("u_{}", URL_SAFE_NO_PAD.encode(hash.finalize()))
}

pub(super) fn binding(cfg: &AuthConfig) -> [u8; 32] {
    Sha256::digest(serde_json::to_vec(cfg).expect("serializable auth config")).into()
}

pub(super) fn extract_groups(map: &BTreeMap<String, Value>, key: &str) -> Option<Vec<String>> {
    let object = serde_json::to_value(map).ok()?;
    let value = if key.starts_with('/') {
        object.pointer(key)?
    } else {
        object.get(key)?
    };
    let mut groups: Vec<String> = match value {
        Value::Array(arr) => arr
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        Value::String(s) => s.split([',', ' ']).map(str::to_owned).collect(),
        _ => Vec::new(),
    };
    groups.retain(|g| !g.is_empty());
    groups.sort();
    groups.dedup();
    Some(groups)
}

pub fn secure_url(url: &openidconnect::url::Url) -> bool {
    url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
        && (url.scheme() == "https"
            || (url.scheme() == "http"
                && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))))
}

pub fn check_origin(cfg: &AuthConfig, headers: &HeaderMap) -> Result<(), AppError> {
    if headers.get("sec-fetch-site").and_then(|v| v.to_str().ok()) == Some("cross-site") {
        return Err(AppError::Unauthorized(
            "cross-site request rejected".to_owned(),
        ));
    }
    if let Some(origin) = headers.get(header::ORIGIN) {
        let expected = cfg
            .redirect_url
            .as_deref()
            .and_then(|u| openidconnect::url::Url::parse(u).ok())
            .map(|u| u.origin().ascii_serialization());
        if expected.as_deref() != origin.to_str().ok() {
            return Err(AppError::Unauthorized("invalid request origin".to_owned()));
        }
    }
    Ok(())
}

pub fn session_binding(headers: &HeaderMap) -> Option<[u8; 32]> {
    extract_cookie(headers, SESSION_COOKIE).map(|sid| Sha256::digest(sid.as_bytes()).into())
}

pub(super) fn cookie(cfg: &AuthConfig, name: &str, value: &str, ttl: u64) -> String {
    let secure = if cfg
        .redirect_url
        .as_deref()
        .is_some_and(|u| u.starts_with("https://"))
    {
        "; Secure"
    } else {
        ""
    };
    format!("{name}={value}; Path=/; HttpOnly; SameSite=Lax; Max-Age={ttl}{secure}")
}

pub(super) fn extract_cookie<'a>(headers: &'a HeaderMap, target: &str) -> Option<&'a str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|s| s.split(';'))
        .filter_map(|s| s.trim().split_once('='))
        .find_map(|(name, value)| (name == target).then_some(value))
}

pub(super) fn now_seconds() -> u64 {
    now_millis() / 1000
}
