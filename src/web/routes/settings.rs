use crate::{
    domain::{BuiltinTool, UserContext},
    error::AppError,
    mcp::clean_bearer,
    schedule::ScheduleInput,
    state::AppState,
    web::views::render_schedules,
};
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
    response::Html,
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
pub struct SelectProfilePayload {
    pub profile: String,
    pub chat_id: Option<String>,
}

pub async fn select_profile(
    State(state): State<AppState>,
    user: UserContext,
    Json(payload): Json<SelectProfilePayload>,
) -> Result<Json<Value>, AppError> {
    let effective = state.effective_for(&user, Some(&payload.profile), None, true)?;
    let user_runtime = state
        .storage()
        .set_active_profile(&user.user_id, effective.profile_id.clone())
        .await?;

    if let Some(chat_id) = payload
        .chat_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if effective.temporary_only {
            return Ok(Json(json!({ "redirect": "/" })));
        }
        let _guard = state.generation_guard(&user.user_id).await?;
        let mut chat = state.storage().get_chat(&user.user_id, chat_id).await?;
        let profile_runtime = user_runtime.profile(&effective.profile_id);
        let (chosen, reasoning) = state.resolve_selection(
            &effective,
            Some(&chat.model),
            chat.reasoning.as_deref(),
            &profile_runtime,
            false,
        )?;
        chat.profile = Some(effective.profile_id.clone());
        if let Some(model) = chosen {
            chat.model = model.id;
            chat.reasoning = reasoning;
        }
        state.storage().save_chat(&user.user_id, &chat).await?;
        return Ok(Json(json!({ "redirect": format!("/c/{}", chat.id) })));
    }

    Ok(Json(json!({ "redirect": "/" })))
}

#[derive(Deserialize)]
pub struct PreferencesPayload {
    pub profile: Option<String>,
    pub model: Option<String>,
    pub reasoning: Option<String>,
}

pub async fn update_preferences(
    State(state): State<AppState>,
    user: UserContext,
    Json(payload): Json<PreferencesPayload>,
) -> Result<StatusCode, AppError> {
    let user_runtime = state.storage().get_user_runtime(&user.user_id).await?;
    let effective = state.effective_for(
        &user,
        payload.profile.as_deref(),
        user_runtime.active_profile.as_deref(),
        payload.profile.is_some(),
    )?;
    let profile_runtime = user_runtime.profile(&effective.profile_id);
    let (chosen, reasoning) = state.resolve_selection(
        &effective,
        payload.model.as_deref(),
        payload.reasoning.as_deref(),
        &profile_runtime,
        true,
    )?;
    state
        .storage()
        .update_preferences(
            &user.user_id,
            &effective.profile_id,
            chosen.map(|m| m.id),
            Some(reasoning),
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct UpdateToolPayload {
    pub profile: Option<String>,
    name: BuiltinTool,
    enabled: bool,
}

pub async fn update_tool(
    State(state): State<AppState>,
    user: UserContext,
    Json(payload): Json<UpdateToolPayload>,
) -> Result<StatusCode, AppError> {
    let user_runtime = state.storage().get_user_runtime(&user.user_id).await?;
    let effective = state.effective_for(
        &user,
        payload.profile.as_deref(),
        user_runtime.active_profile.as_deref(),
        payload.profile.is_some(),
    )?;
    if payload.name.label().is_none() || !effective.allows_tool(payload.name) {
        return Err(AppError::NotFound(format!(
            "tool '{}' is not allowed",
            payload.name.name()
        )));
    }
    state
        .storage()
        .update_tool_state(
            &user.user_id,
            &effective.profile_id,
            payload.name,
            payload.enabled,
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn list_schedules(
    State(state): State<AppState>,
    user: UserContext,
) -> Result<Html<String>, AppError> {
    render_schedules(&state.scheduler().list(&user.user_id).await?)
}

#[derive(Deserialize)]
pub struct SchedulePayload {
    #[serde(flatten)]
    schedule: ScheduleInput,
    profile: Option<String>,
    model: Option<String>,
    reasoning: Option<String>,
}

pub async fn add_schedule(
    State(state): State<AppState>,
    user: UserContext,
    Json(payload): Json<SchedulePayload>,
) -> Result<StatusCode, AppError> {
    let user_runtime = state.storage().get_user_runtime(&user.user_id).await?;
    let effective = state.effective_for(
        &user,
        payload.profile.as_deref(),
        user_runtime.active_profile.as_deref(),
        payload.profile.is_some(),
    )?;
    if effective.temporary_only {
        return Err(AppError::BadRequest(
            "automations are disabled for temporary-only profiles".to_owned(),
        ));
    }
    if !effective.allows_tool(BuiltinTool::SchedulePrompt) {
        return Err(AppError::NotFound("automations are not allowed".to_owned()));
    }
    let profile_runtime = user_runtime.profile(&effective.profile_id);
    let (model, reasoning) = state.resolve_selection(
        &effective,
        payload.model.as_deref(),
        payload.reasoning.as_deref(),
        &profile_runtime,
        true,
    )?;
    let model = model.ok_or_else(|| AppError::BadRequest("no models configured".to_owned()))?;
    state
        .scheduler()
        .add(
            &user.user_id,
            &effective.profile_id,
            &model.id,
            reasoning,
            payload.schedule,
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn delete_schedule(
    State(state): State<AppState>,
    user: UserContext,
    Path(id): Path<String>,
) -> Result<StatusCode, AppError> {
    state.scheduler().delete(&user.user_id, &id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct UpdateMcpPayload {
    pub profile: Option<String>,
    pub name: String,
    pub enabled: Option<bool>,
    pub auth_key: Option<String>,
}

pub async fn update_mcp(
    State(state): State<AppState>,
    user: UserContext,
    Json(payload): Json<UpdateMcpPayload>,
) -> Result<StatusCode, AppError> {
    let user_runtime = state.storage().get_user_runtime(&user.user_id).await?;
    let effective = state.effective_for(
        &user,
        payload.profile.as_deref(),
        user_runtime.active_profile.as_deref(),
        payload.profile.is_some(),
    )?;
    let srv = effective
        .mcp
        .iter()
        .find(|s| s.name == payload.name)
        .ok_or_else(|| AppError::NotFound(format!("mcp server '{}' not found", payload.name)))?;

    let auth_update = payload
        .auth_key
        .as_deref()
        .map(|raw| clean_bearer(Some(raw)));
    let evict = auth_update.is_some() || payload.enabled == Some(false);
    state
        .storage()
        .update_mcp_state(
            &user.user_id,
            &effective.profile_id,
            &srv.name,
            payload.enabled,
            auth_update,
        )
        .await?;

    if evict {
        state.mcp().evict_server(&user.user_id, &srv.name).await;
    }

    Ok(StatusCode::NO_CONTENT)
}
