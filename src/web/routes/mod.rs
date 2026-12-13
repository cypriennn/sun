pub mod auth;
pub mod chats;
pub mod files;
pub mod folders;
pub mod mcp_oauth;
pub mod settings;
pub mod stream;

use crate::{
    domain::{Chat, UserContext},
    error::AppError,
    files as file_store,
    mcp::clean_bearer,
    state::AppState,
    web::views::{McpViewItem, PageView, render_forbidden, render_page},
};
use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};

pub async fn healthz() -> &'static str {
    "ok"
}

pub async fn index(State(state): State<AppState>, user: UserContext) -> Result<Response, AppError> {
    render_chat_view(&state, &user, None).await
}

pub async fn chat_page(
    State(state): State<AppState>,
    user: UserContext,
    Path(id): Path<String>,
) -> Result<Response, AppError> {
    let chat = state.storage().get_chat(&user.user_id, &id).await?;
    render_chat_view(&state, &user, Some(chat)).await
}

async fn render_chat_view(
    state: &AppState,
    user: &UserContext,
    chat: Option<Chat>,
) -> Result<Response, AppError> {
    let cfg = state.config();
    let profiles = cfg.accessible_profiles(user);
    if profiles.is_empty() {
        return Ok((
            StatusCode::FORBIDDEN,
            render_forbidden(&cfg.branding, cfg.auth.enabled)?,
        )
            .into_response());
    }

    let user_runtime = state.storage().get_user_runtime(&user.user_id).await?;
    let effective = state.effective_for(
        user,
        chat.as_ref().and_then(|c| c.profile.as_deref()),
        user_runtime.active_profile.as_deref(),
        false,
    )?;
    let profile_runtime = user_runtime.profile(&effective.profile_id);
    let sidebar = state.storage().list_sidebar(&user.user_id).await?;
    let models = &effective.models;
    let shared_files = match &chat {
        Some(c) => file_store::list_shared_files(state.storage(), &user.user_id, &c.id).await?,
        None => Vec::new(),
    };
    let active_mcp = effective.resolve_enabled_mcp(&profile_runtime);
    let mut mcp_views = Vec::with_capacity(effective.mcp.len());
    for s in &effective.mcp {
        let oauth_connected = if s.oauth.is_some() {
            Some(state.mcp().oauth_connected(&user.user_id, s).await)
        } else {
            None
        };
        mcp_views.push(McpViewItem {
            name: s.name.clone(),
            enabled: active_mcp.iter().any(|a| a.name == s.name),
            has_key: clean_bearer(user_runtime.mcp_auth_key(&s.name)).is_some(),
            oauth_connected,
        });
    }
    let builtin_tools: Vec<_> = effective.builtin_tools(&profile_runtime).collect();

    let (chosen, reasoning) = state.resolve_selection(
        &effective,
        chat.as_ref().map(|c| c.model.as_str()),
        chat.as_ref().and_then(|c| c.reasoning.as_deref()),
        &profile_runtime,
        false,
    )?;

    Ok(render_page(&PageView {
        config: &cfg,
        effective: &effective,
        profiles: &profiles,
        sidebar: &sidebar,
        chat: chat.as_ref(),
        shared_files: &shared_files,
        builtin_tools: &builtin_tools,
        mcp_views: &mcp_views,
        models,
        active_model: chosen.as_ref().map(|m| m.id.as_str()),
        active_reasoning: reasoning.as_deref(),
    })?
    .into_response())
}
