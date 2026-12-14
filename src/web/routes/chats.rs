use crate::{
    domain::{BuiltinTool, Chat, ChatSummary, Message, Role, UserContext},
    error::AppError,
    files,
    llm::{ChatCompletionRequest, LlmEvent, PreparedMessage},
    markdown,
    state::AppState,
    storage::{new_id, now_millis, sanitize_folder},
};
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
pub struct CreateChatPayload {
    pub folder: Option<String>,
    pub profile: Option<String>,
}

pub async fn create_chat(
    State(state): State<AppState>,
    user: UserContext,
    Json(payload): Json<CreateChatPayload>,
) -> Result<Json<Chat>, AppError> {
    let user_runtime = state.storage().get_user_runtime(&user.user_id).await?;
    let effective = state.effective_for(
        &user,
        payload.profile.as_deref(),
        user_runtime.active_profile.as_deref(),
        payload.profile.is_some(),
    )?;
    if effective.temporary_only {
        return Err(AppError::BadRequest(
            "this profile only allows temporary chats".to_owned(),
        ));
    }
    let profile_runtime = user_runtime.profile(&effective.profile_id);
    let (chosen, reasoning) =
        state.resolve_selection(&effective, None, None, &profile_runtime, false)?;
    let model_id = chosen
        .map(|m| m.id)
        .ok_or_else(|| AppError::BadRequest("no models configured".to_owned()))?;
    Ok(Json(
        state
            .storage()
            .create_chat(
                &user.user_id,
                Some(effective.profile_id),
                model_id,
                reasoning,
                payload.folder,
            )
            .await?,
    ))
}

#[derive(Deserialize)]
pub struct PatchChatPayload {
    pub title: Option<String>,
    pub folder: Option<String>,
    pub system_prompt: Option<String>,
    pub model: Option<String>,
    pub reasoning: Option<String>,
}

pub async fn patch_chat(
    State(state): State<AppState>,
    user: UserContext,
    Path(id): Path<String>,
    Json(payload): Json<PatchChatPayload>,
) -> Result<Json<Chat>, AppError> {
    let _guard = state.generation_guard(&user.user_id).await?;
    let mut chat = state.storage().get_chat(&user.user_id, &id).await?;
    let user_runtime = state.storage().get_user_runtime(&user.user_id).await?;
    let effective = state.effective_for(
        &user,
        chat.profile.as_deref(),
        user_runtime.active_profile.as_deref(),
        false,
    )?;
    let profile_runtime = user_runtime.profile(&effective.profile_id);

    if let Some(title) = payload
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        chat.title = title.chars().take(80).collect();
    }
    if let Some(folder) = payload.folder {
        let trimmed = folder.trim();
        chat.folder = (!trimmed.is_empty())
            .then(|| sanitize_folder(trimmed))
            .transpose()?;
    }
    if let Some(sys) = payload.system_prompt {
        let trimmed = sys.trim();
        chat.system_prompt = (!trimmed.is_empty()).then(|| trimmed.to_owned());
    }
    if payload.model.is_some() || payload.reasoning.is_some() {
        let req_model = payload.model.as_deref().or(Some(chat.model.as_str()));
        let req_reasoning = match &payload.reasoning {
            Some(r) => Some(r.as_str()),
            None if payload.model.is_none() => chat.reasoning.as_deref(),
            None => None,
        };
        let (chosen, reasoning) = state.resolve_selection(
            &effective,
            req_model,
            req_reasoning,
            &profile_runtime,
            true,
        )?;
        if let Some(m) = chosen {
            chat.model.clone_from(&m.id);
            chat.reasoning.clone_from(&reasoning);
            state
                .storage()
                .update_preferences(
                    &user.user_id,
                    &effective.profile_id,
                    Some(m.id),
                    Some(reasoning),
                )
                .await?;
        }
    }

    state.storage().save_chat(&user.user_id, &chat).await?;
    Ok(Json(chat))
}

pub async fn delete_chat(
    State(state): State<AppState>,
    user: UserContext,
    Path(id): Path<String>,
) -> Result<StatusCode, AppError> {
    let _guard = state.generation_guard(&user.user_id).await?;
    state.storage().delete_chat(&user.user_id, &id).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn delete_message(
    State(state): State<AppState>,
    user: UserContext,
    Path((id, message_id)): Path<(String, String)>,
) -> Result<Json<Value>, AppError> {
    let _guard = state.generation_guard(&user.user_id).await?;
    let store = state.storage();
    let mut chat = store.get_chat(&user.user_id, &id).await?;
    chat.delete_message(&message_id)?;
    store.save_chat(&user.user_id, &chat).await?;
    Ok(Json(json!({ "estimated_tokens": chat.estimated_tokens() })))
}

#[derive(Deserialize)]
pub struct ForkPayload {
    through: String,
}

pub async fn fork_chat(
    State(state): State<AppState>,
    user: UserContext,
    Path(id): Path<String>,
    Json(payload): Json<ForkPayload>,
) -> Result<Json<ChatSummary>, AppError> {
    let _guard = state.generation_guard(&user.user_id).await?;
    let store = state.storage();
    let chat = store.get_chat(&user.user_id, &id).await?;
    let user_runtime = store.get_user_runtime(&user.user_id).await?;
    let effective = state.effective_for(
        &user,
        chat.profile.as_deref(),
        user_runtime.active_profile.as_deref(),
        false,
    )?;
    if effective.temporary_only || !effective.allows_tool(BuiltinTool::ForkChat) {
        return Err(AppError::NotFound("forking is not allowed".to_owned()));
    }
    Ok(Json(
        store
            .fork_chat(&user.user_id, chat, &payload.through)
            .await?,
    ))
}

#[derive(Deserialize)]
pub struct AnswerQuestionPayload {
    pub question_id: String,
    pub answer: String,
}

pub async fn answer_question(
    State(state): State<AppState>,
    user: UserContext,
    Path(id): Path<String>,
    Json(payload): Json<AnswerQuestionPayload>,
) -> Result<StatusCode, AppError> {
    let trimmed = payload.answer.trim();
    if trimmed.is_empty() {
        return Err(AppError::BadRequest("answer must not be empty".to_owned()));
    }
    state
        .questions()
        .answer(&user.user_id, &id, &payload.question_id, trimmed.to_owned())
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn compact_chat(
    State(state): State<AppState>,
    user: UserContext,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let _guard = state.generation_guard(&user.user_id).await?;
    let mut chat = state.storage().get_chat(&user.user_id, &id).await?;
    if chat.messages.len() < 2 {
        return Err(AppError::BadRequest(
            "at least two messages are required to compact memory".to_owned(),
        ));
    }

    let user_runtime = state.storage().get_user_runtime(&user.user_id).await?;
    let effective = state.effective_for(
        &user,
        chat.profile.as_deref(),
        user_runtime.active_profile.as_deref(),
        false,
    )?;
    let profile_runtime = user_runtime.profile(&effective.profile_id);
    let (chosen_opt, reasoning) = state.resolve_selection(
        &effective,
        Some(&chat.model),
        chat.reasoning.as_deref(),
        &profile_runtime,
        false,
    )?;
    let chosen_model =
        chosen_opt.ok_or_else(|| AppError::BadRequest("no models configured".to_owned()))?;

    let mut prepared =
        files::prepare_messages(state.storage(), &user.user_id, &chat.id, &chat.messages).await;
    prepared.push(PreparedMessage {
        role: Role::User,
        text: "Compact our entire conversation above into a dense, self-contained context summary preserving all key facts, technical details, code snippets, file names, decisions, and open tasks.".to_owned(),
        parts: Vec::new(),
        reasoning_items: Vec::new(),
        tool_calls: Vec::new(),
        tool_call_id: None,
    });

    let api_key = state.llm_api_key(&effective);
    let mut llm_rx = state
        .stream_completion(&user, &effective, ChatCompletionRequest {
            base_url: &effective.llm_base_url,
            api_key: api_key.as_deref(),
            model: &chosen_model.id,
            reasoning: reasoning.as_deref(),
            system_prompt: Some(
                "You are a precision context-compaction engine. Output only a structured, dense Markdown summary of the conversation with zero filler.",
            ),
            messages: &prepared,
            tools: &[],
            timeout: None,
        })
        .await?;

    let mut summary = String::new();
    while let Some(ev) = llm_rx.recv().await {
        match ev? {
            LlmEvent::Delta { content, .. } => summary.push_str(&content),
            LlmEvent::ToolCalls { .. } | LlmEvent::Usage(_) => {}
        }
    }

    let summary_trimmed = summary.trim();
    if summary_trimmed.is_empty() {
        return Err(AppError::Upstream(
            "compaction returned an empty summary".to_owned(),
        ));
    }

    let now = now_millis();
    let user_marker = Message {
        id: new_id(),
        role: Role::User,
        content: "[Compacted conversation context]".to_owned(),
        model_name: None,
        reasoning: None,
        reasoning_items: Vec::new(),
        attachments: Vec::new(),
        tool_calls: Vec::new(),
        tool_call_id: None,
        created_at: now,
    };
    let assistant_summary = make_assistant_msg(
        new_id(),
        chosen_model.display_name(),
        summary_trimmed.to_owned(),
        String::new(),
    );

    let mut resp_json = json!({
        "user_msg": {
            "id": user_marker.id,
            "html": markdown::render(&user_marker.content),
            "raw": user_marker.content,
            "created_at": user_marker.created_at,
        },
        "assistant_msg": {
            "id": assistant_summary.id,
            "html": markdown::render(&assistant_summary.content),
            "raw": assistant_summary.content,
            "model_name": assistant_summary.model_name,
            "created_at": assistant_summary.created_at,
        }
    });

    chat.messages = vec![user_marker, assistant_summary];
    resp_json["estimated_tokens"] = json!(chat.estimated_tokens());
    state.storage().save_chat(&user.user_id, &chat).await?;

    Ok(Json(resp_json))
}

pub(super) fn make_assistant_msg(
    id: String,
    model_name: &str,
    content: String,
    reasoning: String,
) -> Message {
    Message {
        id,
        role: Role::Assistant,
        content,
        model_name: Some(model_name.to_owned()),
        reasoning: (!reasoning.is_empty()).then_some(reasoning),
        reasoning_items: Vec::new(),
        attachments: Vec::new(),
        tool_calls: Vec::new(),
        tool_call_id: None,
        created_at: now_millis(),
    }
}
