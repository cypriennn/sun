use crate::{
    domain::{BuiltinTool, SearchScope, UserContext},
    error::AppError,
    state::AppState,
};
use axum::{Json, extract::State, http::StatusCode};
use serde::Deserialize;

#[derive(Deserialize)]
pub struct FolderNamePayload {
    pub name: String,
}

#[derive(Deserialize)]
pub struct RenameFolderPayload {
    pub old_name: String,
    pub new_name: String,
}

#[derive(Deserialize)]
pub struct FolderSearchPayload {
    profile: Option<String>,
    name: String,
    scope: SearchScope,
}

pub async fn update_folder_search(
    State(state): State<AppState>,
    user: UserContext,
    Json(payload): Json<FolderSearchPayload>,
) -> Result<StatusCode, AppError> {
    let user_runtime = state.storage().get_user_runtime(&user.user_id).await?;
    let effective = state.effective_for(
        &user,
        payload.profile.as_deref(),
        user_runtime.active_profile.as_deref(),
        payload.profile.is_some(),
    )?;
    if !effective.allows_tool(BuiltinTool::Search) {
        return Err(AppError::NotFound("search is not allowed".to_owned()));
    }
    let _guard = state.generation_guard(&user.user_id).await?;
    state
        .storage()
        .update_folder_search(&user.user_id, &payload.name, payload.scope)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn create_folder(
    State(state): State<AppState>,
    user: UserContext,
    Json(payload): Json<FolderNamePayload>,
) -> Result<StatusCode, AppError> {
    state
        .storage()
        .create_folder(&user.user_id, &payload.name)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn rename_folder(
    State(state): State<AppState>,
    user: UserContext,
    Json(payload): Json<RenameFolderPayload>,
) -> Result<StatusCode, AppError> {
    let _guard = state.generation_guard(&user.user_id).await?;
    state
        .storage()
        .rename_folder(&user.user_id, &payload.old_name, &payload.new_name)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn delete_folder(
    State(state): State<AppState>,
    user: UserContext,
    Json(payload): Json<FolderNamePayload>,
) -> Result<StatusCode, AppError> {
    let _guard = state.generation_guard(&user.user_id).await?;
    state
        .storage()
        .delete_folder(&user.user_id, &payload.name)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
