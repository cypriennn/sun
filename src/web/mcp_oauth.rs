use crate::{
    auth::session_binding, config::McpServerConfig, domain::UserContext, error::AppError,
    mcp::Callback, state::AppState, storage::validate_id,
};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::Redirect,
};
use openidconnect::url::Url;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
pub struct Connect {
    chat_id: Option<String>,
}

pub async fn connect(
    State(state): State<AppState>,
    user: UserContext,
    headers: HeaderMap,
    Path(name): Path<String>,
    Json(payload): Json<Connect>,
) -> Result<Json<Value>, AppError> {
    let server = oauth_server(&state, &user, &name)?;
    let browser = signed_in_browser(&headers)?;
    let cfg = state.config();
    let mut redirect = cfg
        .auth
        .redirect_url
        .as_deref()
        .and_then(|url| Url::parse(url).ok())
        .ok_or_else(|| AppError::Internal("missing OIDC redirect URL".to_owned()))?;
    redirect.set_path(&format!("/auth/mcp/{name}/callback"));
    let return_to = if let Some(id) = payload.chat_id {
        validate_id(&id)?;
        format!("/c/{id}")
    } else {
        "/".to_owned()
    };
    let url = state
        .mcp()
        .start_oauth(&user.user_id, &server, browser, redirect, return_to)
        .await?;
    Ok(Json(json!({ "url": url })))
}

pub async fn callback(
    State(state): State<AppState>,
    user: UserContext,
    headers: HeaderMap,
    Path(name): Path<String>,
    Query(callback): Query<Callback>,
) -> Result<Redirect, AppError> {
    let server = oauth_server(&state, &user, &name)?;
    let browser = signed_in_browser(&headers)?;
    let return_to = state
        .mcp()
        .finish_oauth(&user.user_id, &server, browser, callback)
        .await?;
    Ok(Redirect::to(&return_to))
}

pub async fn disconnect(
    State(state): State<AppState>,
    user: UserContext,
    Path(name): Path<String>,
) -> Result<StatusCode, AppError> {
    let server = oauth_server(&state, &user, &name)?;
    state.mcp().disconnect_oauth(&user.user_id, &server).await;
    Ok(StatusCode::NO_CONTENT)
}

fn oauth_server(
    state: &AppState,
    user: &UserContext,
    name: &str,
) -> Result<McpServerConfig, AppError> {
    if !state.config().auth.enabled || user.user_id == "local" {
        return Err(AppError::Unauthorized(
            "MCP OAuth requires OIDC sign-in".to_owned(),
        ));
    }
    state
        .effective_for(user)
        .mcp
        .into_iter()
        .find(|server| server.name == name && server.oauth.is_some())
        .ok_or_else(|| AppError::NotFound(format!("MCP OAuth for '{name}' not found")))
}

fn signed_in_browser(headers: &HeaderMap) -> Result<[u8; 32], AppError> {
    session_binding(headers)
        .ok_or_else(|| AppError::Unauthorized("MCP OAuth requires OIDC sign-in".to_owned()))
}
