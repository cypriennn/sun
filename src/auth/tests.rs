use super::{
    AuthManager, Session, derive_user_id,
    http::{SESSION_COOKIE, binding, cookie, extract_groups, now_seconds},
};
use crate::{config::AuthConfig, domain::UserContext};
use axum::http::{HeaderMap, header};
use openidconnect::CsrfToken;
use serde_json::Value;
use std::collections::BTreeMap;

#[tokio::test]
async fn opaque_sessions_expire_and_do_not_survive_restart_or_logout() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let cfg = AuthConfig {
        enabled: true,
        redirect_url: Some("https://sun.example.com/auth/callback".to_owned()),
        ..Default::default()
    };
    let auth = AuthManager::new().expect("auth");
    let sid = CsrfToken::new_random().secret().clone();
    let headers = HeaderMap::from_iter([(
        header::COOKIE,
        format!("sun_session={sid}").parse().expect("cookie"),
    )]);
    auth.sessions.lock().await.insert(
        sid.clone(),
        Session {
            user: UserContext {
                user_id: derive_user_id("issuer", "subject"),
                groups: vec!["sre".to_owned()],
            },
            id_token: None,
            binding: binding(&cfg),
            expires: now_seconds() + 60,
        },
    );
    assert!(auth.verify_session(&cfg, &headers).await.is_some());
    assert!(
        AuthManager::new()
            .expect("auth")
            .verify_session(&cfg, &headers)
            .await
            .is_none()
    );
    let cookie = cookie(&cfg, SESSION_COOKIE, &sid, 60);
    assert!(
        cookie.contains("; Secure") && cookie.contains("HttpOnly") && !cookie.contains("Domain=")
    );
    auth.sessions
        .lock()
        .await
        .get_mut(&sid)
        .expect("session")
        .expires = now_seconds();
    assert!(auth.verify_session(&cfg, &headers).await.is_none());
    assert!(auth.sessions.lock().await.is_empty());
    assert_eq!(
        extract_groups(
            &BTreeMap::from([("realm_access".to_owned(), json_value())]),
            "/realm_access/roles"
        ),
        Some(vec!["sre".to_owned()])
    );
}

fn json_value() -> Value {
    serde_json::json!({"roles": ["sre", "sre"]})
}
