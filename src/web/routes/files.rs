use crate::{
    domain::{SharedFile, UserContext},
    error::AppError,
    files,
    state::AppState,
};
use axum::{
    Json,
    body::Bytes,
    extract::{Multipart, Path, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};

pub async fn list_files(
    State(state): State<AppState>,
    user: UserContext,
    Path(id): Path<String>,
) -> Result<Json<Vec<SharedFile>>, AppError> {
    let _ = state.storage().get_chat(&user.user_id, &id).await?;
    let items = files::list_shared_files(state.storage(), &user.user_id, &id).await?;
    Ok(Json(items))
}

pub async fn upload_files(
    State(state): State<AppState>,
    user: UserContext,
    Path(id): Path<String>,
    multipart: Multipart,
) -> Result<Json<Vec<SharedFile>>, AppError> {
    let _guard = state.generation_guard(&user.user_id).await?;
    let chat = state.storage().get_chat(&user.user_id, &id).await?;
    let user_runtime = state.storage().get_user_runtime(&user.user_id).await?;
    let effective = state.effective_for(
        &user,
        chat.profile.as_deref(),
        user_runtime.active_profile.as_deref(),
        false,
    )?;
    if effective.temporary_only {
        return Err(AppError::BadRequest(
            "this profile only allows temporary chats".to_owned(),
        ));
    }
    let uploaded = files::upload_multipart(
        state.storage(),
        &user.user_id,
        &id,
        effective.max_file_size,
        multipart,
    )
    .await?;
    Ok(Json(uploaded))
}

pub async fn download_file(
    State(state): State<AppState>,
    user: UserContext,
    Path((id, name)): Path<(String, String)>,
) -> Result<Response, AppError> {
    let (safe_name, mime, bytes) =
        files::read_shared_file(state.storage(), &user.user_id, &id, &name).await?;
    let disp_kind = if mime.starts_with("image/") {
        "inline"
    } else {
        "attachment"
    };
    let escaped_name: String = safe_name
        .chars()
        .filter(|&c| c != '"' && c != '\\' && !c.is_control())
        .collect();
    let disposition = format!("{disp_kind}; filename=\"{escaped_name}\"");

    let mut resp = Bytes::from(bytes).into_response();
    let headers = resp.headers_mut();
    if let Ok(ct) = HeaderValue::from_str(&mime) {
        headers.insert(header::CONTENT_TYPE, ct);
    }
    if let Ok(cd) = HeaderValue::from_str(&disposition) {
        headers.insert(header::CONTENT_DISPOSITION, cd);
    }
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'none'; img-src 'self' data:; style-src 'unsafe-inline'; sandbox",
        ),
    );
    Ok(resp)
}

pub async fn delete_file(
    State(state): State<AppState>,
    user: UserContext,
    Path((id, name)): Path<(String, String)>,
) -> Result<StatusCode, AppError> {
    let _guard = state.generation_guard(&user.user_id).await?;
    files::delete_shared_file(state.storage(), &user.user_id, &id, &name).await?;
    Ok(StatusCode::NO_CONTENT)
}
