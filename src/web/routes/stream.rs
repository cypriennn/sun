use super::chats::make_assistant_msg;
use crate::{
    domain::{Attachment, BuiltinTool, Chat, Message, Role, SearchScope, UserContext},
    error::AppError,
    files,
    llm::{ChatCompletionRequest, LlmEvent},
    markdown,
    state::AppState,
    storage::{new_id, now_millis},
    tools,
    web::views::{render_tool_activity, tool_preview},
};
use axum::{
    Json,
    body::{Body, Bytes},
    extract::State,
    http::{HeaderValue, header},
    response::{IntoResponse, Response},
};
use futures_util::stream;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    convert::Infallible,
    time::{Duration, Instant},
};
use tokio::sync::mpsc;

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StreamAction {
    Send {
        #[serde(default)]
        content: String,
        #[serde(default)]
        attachments: Vec<String>,
    },
    Edit {
        message_id: String,
        content: String,
    },
    Retry {
        message_id: String,
    },
}

#[derive(Deserialize)]
pub struct StreamRequest {
    pub chat_id: Option<String>,
    pub profile: Option<String>,
    pub folder: Option<String>,
    pub system_prompt: Option<String>,
    pub model: Option<String>,
    pub reasoning: Option<String>,
    temporary: Option<Vec<TemporaryMessage>>,
    browser_time_zone: Option<tools::BrowserTimeZone>,
    pub action: StreamAction,
}

#[derive(Deserialize)]
struct TemporaryMessage {
    id: String,
    role: Role,
    content: String,
}

pub async fn stream_chat(
    State(state): State<AppState>,
    user: UserContext,
    Json(req): Json<StreamRequest>,
) -> Result<Response, AppError> {
    let guard = state.generation_guard(&user.user_id).await?;
    let prev_runtime = state.storage().get_user_runtime(&user.user_id).await?;
    let temporary = req.temporary.is_some();

    let existing_chat = match req.chat_id.as_deref().filter(|s| !s.is_empty()) {
        Some(id) if !temporary => Some(state.storage().get_chat(&user.user_id, id).await?),
        Some(_) => {
            return Err(AppError::BadRequest(
                "temporary chats cannot use saved chats or attachments".to_owned(),
            ));
        }
        None => None,
    };

    let accessible = state.config().accessible_profiles(&user);
    let effective = if let Some(chat) = &existing_chat {
        if let Some(chat_profile) = chat
            .profile
            .as_deref()
            .filter(|cp| accessible.iter().any(|p| p.id == *cp))
        {
            if let Some(req_profile) = req
                .profile
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                && req_profile != chat_profile
            {
                return Err(AppError::BadRequest(format!(
                    "chat belongs to profile '{chat_profile}', not '{req_profile}'"
                )));
            }
            state.effective_for(&user, Some(chat_profile), None, true)?
        } else {
            state.effective_for(
                &user,
                req.profile.as_deref(),
                prev_runtime.active_profile.as_deref(),
                req.profile.is_some(),
            )?
        }
    } else {
        state.effective_for(
            &user,
            req.profile.as_deref(),
            prev_runtime.active_profile.as_deref(),
            req.profile.is_some(),
        )?
    };

    if effective.temporary_only && !temporary {
        return Err(AppError::BadRequest(
            "this profile only allows temporary chats".to_owned(),
        ));
    }

    state
        .storage()
        .check_token_limit(&user.user_id, effective.max_tokens_limit())
        .await?;

    let prev_profile_runtime = prev_runtime.profile(&effective.profile_id);
    let (chosen_opt, reasoning) = state.resolve_selection(
        &effective,
        req.model.as_deref(),
        req.reasoning.as_deref(),
        &prev_profile_runtime,
        true,
    )?;
    let chosen_model =
        chosen_opt.ok_or_else(|| AppError::BadRequest("no models configured".to_owned()))?;

    let user_runtime = if temporary {
        prev_runtime
    } else {
        state
            .storage()
            .update_preferences(
                &user.user_id,
                &effective.profile_id,
                Some(chosen_model.id.clone()),
                Some(reasoning.clone()),
            )
            .await?
    };

    let mut chat = if let Some(history) = req.temporary {
        if matches!(&req.action, StreamAction::Send { attachments, .. } if !attachments.is_empty())
        {
            return Err(AppError::BadRequest(
                "temporary chats cannot use saved chats or attachments".to_owned(),
            ));
        }
        let mut chat = Chat::new(
            Some(effective.profile_id.clone()),
            chosen_model.id.clone(),
            reasoning.clone(),
        );
        for entry in history {
            crate::storage::validate_id(&entry.id)?;
            if !matches!(entry.role, Role::User | Role::Assistant) {
                return Err(AppError::BadRequest(
                    "invalid temporary message role".to_owned(),
                ));
            }
            chat.messages.push(Message {
                id: entry.id,
                ..Message::text(entry.role, entry.content)
            });
        }
        chat
    } else if let Some(mut chat) = existing_chat {
        chat.profile = Some(effective.profile_id.clone());
        chat
    } else {
        state
            .storage()
            .create_chat(
                &user.user_id,
                Some(effective.profile_id.clone()),
                chosen_model.id.clone(),
                reasoning.clone(),
                req.folder,
            )
            .await?
    };

    chat.model.clone_from(&chosen_model.id);
    chat.reasoning.clone_from(&reasoning);
    if let Some(sys) = req.system_prompt {
        let trimmed = sys.trim();
        chat.system_prompt = (!trimmed.is_empty()).then(|| trimmed.to_owned());
    }

    let folder_scope = match chat.folder.as_deref() {
        Some(folder) if effective.allows_tool(BuiltinTool::Search) => Some(
            state
                .storage()
                .folder_search_scope(&user.user_id, folder)
                .await?,
        ),
        _ => None,
    };
    let user_msg_event = apply_stream_action(&state, &user.user_id, &mut chat, req.action).await?;
    chat.updated_at = now_millis();
    if !temporary {
        state.storage().save_chat(&user.user_id, &chat).await?;
    }

    let (tx, rx) = mpsc::channel::<Result<Bytes, Infallible>>(32);
    let mut assistant_id = new_id();

    let _ = send_ndjson(
        &tx,
        &json!({
            "type": "init",
            "chat_id": chat.id,
            "title": chat.title,
            "folder": chat.folder,
            "user_msg": user_msg_event,
            "assistant_id": assistant_id,
            "model_name": chosen_model.display_name(),
            "estimated_tokens": chat.estimated_tokens(),
        }),
    )
    .await;

    tokio::spawn(async move {
        let _guard = guard;
        let model_name = chosen_model.display_name();
        let sys_prompt =
            effective.resolve_system_prompt(&chosen_model.id, chat.system_prompt.as_deref());
        let profile_runtime = user_runtime.profile(&effective.profile_id);
        let active_mcp = if temporary {
            Vec::new()
        } else {
            effective.resolve_enabled_mcp(&profile_runtime)
        };
        let (mut tools, mcp_routes) = match state
            .mcp()
            .discover_tools(&user.user_id, &active_mcp, &user_runtime)
            .await
        {
            Ok(pair) => pair,
            Err(err) => {
                let _ =
                    send_ndjson(&tx, &json!({ "type": "error", "message": err.to_string() })).await;
                return;
            }
        };
        let active_tools: Vec<_> = effective
            .builtin_tools(&profile_runtime)
            .filter_map(|(tool, enabled)| {
                let enabled = match (tool, folder_scope) {
                    (BuiltinTool::Search, Some(scope)) => scope != SearchScope::Off,
                    _ => enabled,
                };
                (enabled
                    && (!temporary
                        || matches!(
                            tool,
                            BuiltinTool::CurrentTimestamp
                                | BuiltinTool::AskUser
                                | BuiltinTool::CurrentLocation
                        )))
                .then_some(tool)
            })
            .collect();
        tools.extend(
            active_tools
                .iter()
                .copied()
                .filter_map(tools::builtin_tool_spec),
        );
        let search_folder = chat
            .folder
            .as_deref()
            .filter(|_| folder_scope == Some(SearchScope::Folder));

        let api_key = state.llm_api_key(&effective);
        let mut content = String::new();
        let mut thought = String::new();

        let saved_user = (!temporary).then_some(user.user_id.as_str());
        let mut tool_rounds = 0_u32;
        loop {
            let allow_tools = effective
                .max_tool_rounds
                .is_none_or(|limit| tool_rounds < limit);
            let round_tools = if allow_tools { &tools[..] } else { &[] };
            let transcript_bytes = chat.transcript_bytes();
            let prepared =
                files::prepare_messages(state.storage(), &user.user_id, &chat.id, &chat.messages)
                    .await;
            let mut llm_rx = match state
                .stream_completion(
                    &user,
                    &effective,
                    ChatCompletionRequest {
                        base_url: &effective.llm_base_url,
                        api_key: api_key.as_deref(),
                        model: &chosen_model.id,
                        reasoning: reasoning.as_deref(),
                        system_prompt: sys_prompt.as_deref(),
                        messages: &prepared,
                        tools: round_tools,
                        timeout: None,
                    },
                )
                .await
            {
                Ok(r) => r,
                Err(err) => {
                    let _ =
                        send_ndjson(&tx, &json!({ "type": "error", "message": err.to_string() }))
                            .await;
                    return;
                }
            };

            let mut last_render = Instant::now()
                .checked_sub(Duration::from_secs(1))
                .unwrap_or_else(Instant::now);
            let mut dirty = false;
            let mut pending_calls = Vec::new();
            let mut pending_reasoning_items = Vec::new();

            while let Some(ev) = llm_rx.recv().await {
                match ev {
                    Ok(LlmEvent::Delta {
                        content: c_delta,
                        reasoning: r_delta,
                    }) => {
                        content.push_str(&c_delta);
                        thought.push_str(&r_delta);
                        dirty = true;
                        if last_render.elapsed() >= Duration::from_millis(35) {
                            if !send_render(&tx, &content, &thought, transcript_bytes).await {
                                persist_assistant(
                                    &state,
                                    saved_user,
                                    &mut chat,
                                    &assistant_id,
                                    model_name,
                                    &content,
                                    &thought,
                                )
                                .await;
                                return;
                            }
                            last_render = Instant::now();
                            dirty = false;
                        }
                    }
                    Ok(LlmEvent::ToolCalls {
                        calls,
                        reasoning_items,
                    }) => {
                        pending_calls = calls;
                        pending_reasoning_items = reasoning_items;
                    }
                    Ok(LlmEvent::Usage(_)) => {}
                    Err(err) => {
                        persist_assistant(
                            &state,
                            saved_user,
                            &mut chat,
                            &assistant_id,
                            model_name,
                            &content,
                            &thought,
                        )
                        .await;
                        let _ = send_ndjson(
                            &tx,
                            &json!({ "type": "error", "message": err.to_string() }),
                        )
                        .await;
                        return;
                    }
                }
            }

            if dirty && !send_render(&tx, &content, &thought, transcript_bytes).await {
                persist_assistant(
                    &state,
                    saved_user,
                    &mut chat,
                    &assistant_id,
                    model_name,
                    &content,
                    &thought,
                )
                .await;
                return;
            }

            if pending_calls.is_empty() || !allow_tools {
                break;
            }
            tool_rounds = tool_rounds.saturating_add(1);

            chat.messages.push(Message {
                reasoning_items: pending_reasoning_items,
                tool_calls: pending_calls.clone(),
                ..make_assistant_msg(
                    assistant_id,
                    model_name,
                    std::mem::take(&mut content),
                    std::mem::take(&mut thought),
                )
            });

            for call in pending_calls {
                let name = &call.function.name;
                let html = render_tool_activity(&call.function, None, true);
                if !send_ndjson(&tx, &json!({ "type": "tool_start", "html": html })).await {
                    return;
                }
                let output = if let Some(route) = mcp_routes.get(name) {
                    state
                        .mcp()
                        .execute_tool(route, &call.function.arguments)
                        .await
                        .unwrap_or_else(|e| format!("tool error: {e}"))
                } else if let Some(&tool) = active_tools.iter().find(|tool| tool.name() == name) {
                    match tools::execute_builtin(
                        &state,
                        &effective,
                        (&user.user_id, &chat.id, search_folder),
                        tool,
                        &call.function.arguments,
                        &tx,
                        req.browser_time_zone.as_ref(),
                    )
                    .await
                    {
                        Ok(outcome) => {
                            if outcome.shared_changed {
                                let _ =
                                    send_ndjson(&tx, &json!({ "type": "shared_updated" })).await;
                            }
                            outcome.output
                        }
                        Err(e) => format!("tool error: {e}"),
                    }
                } else {
                    format!("tool error: {name} is not enabled")
                };
                let _ = send_ndjson(
                    &tx,
                    &json!({ "type": "tool_end", "output": tool_preview(&output) }),
                )
                .await;

                chat.messages.push(Message {
                    id: new_id(),
                    role: Role::Tool,
                    content: output,
                    model_name: None,
                    reasoning: None,
                    reasoning_items: Vec::new(),
                    attachments: Vec::new(),
                    tool_calls: Vec::new(),
                    tool_call_id: Some(call.id),
                    created_at: now_millis(),
                });
            }
            if !temporary {
                let _ = state.storage().save_chat(&user.user_id, &chat).await;
            }
            assistant_id = new_id();
            if !send_ndjson(
                &tx,
                &json!({ "type": "continue", "assistant_id": assistant_id, "estimated_tokens": chat.estimated_tokens() }),
            )
            .await
            {
                return;
            }
        }

        let final_html = markdown::render(&content);
        let assistant_msg = make_assistant_msg(
            assistant_id.clone(),
            model_name,
            content.clone(),
            thought.clone(),
        );
        let assistant_created_at = assistant_msg.created_at;
        chat.messages.push(assistant_msg);
        chat.updated_at = now_millis();
        if !temporary {
            let _ = state.storage().save_chat(&user.user_id, &chat).await;
        }

        let _ = send_ndjson(
            &tx,
            &json!({
                "type": "done",
                "id": assistant_id,
                "html": final_html,
                "raw": content,
                "reasoning": thought,
                "created_at": assistant_created_at,
                "estimated_tokens": chat.estimated_tokens(),
            }),
        )
        .await;
    });

    let body_stream = stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|b| (b, rx)) });
    Ok((
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/x-ndjson; charset=utf-8"),
            ),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-cache")),
            (
                header::HeaderName::from_static("x-accel-buffering"),
                HeaderValue::from_static("no"),
            ),
        ],
        Body::from_stream(body_stream),
    )
        .into_response())
}

async fn apply_stream_action(
    state: &AppState,
    user_id: &str,
    chat: &mut Chat,
    action: StreamAction,
) -> Result<Option<Value>, AppError> {
    match action {
        StreamAction::Send {
            content,
            attachments,
        } => {
            let trimmed = content.trim();
            let mut resolved_atts: Vec<Attachment> = Vec::with_capacity(attachments.len());
            for raw_name in &attachments {
                let att = files::resolve_shared_file_attachment(
                    state.storage(),
                    user_id,
                    &chat.id,
                    raw_name,
                )
                .await?;
                if !resolved_atts.iter().any(|a| a.name == att.name) {
                    resolved_atts.push(att);
                }
            }
            if trimmed.is_empty() && resolved_atts.is_empty() {
                return Err(AppError::BadRequest("message must not be empty".to_owned()));
            }
            if chat.messages.is_empty() && chat.title == "New chat" {
                let seed = if !trimmed.is_empty() {
                    trimmed
                } else {
                    resolved_atts[0].name.as_str()
                };
                chat.title = derive_title(seed);
            }
            let msg = Message {
                id: new_id(),
                role: Role::User,
                content: trimmed.to_owned(),
                model_name: None,
                reasoning: None,
                reasoning_items: Vec::new(),
                attachments: resolved_atts,
                tool_calls: Vec::new(),
                tool_call_id: None,
                created_at: now_millis(),
            };
            let ev = json!({
                "id": msg.id,
                "html": markdown::render(&msg.content),
                "raw": msg.content,
                "attachments": msg.attachments,
                "created_at": msg.created_at,
            });
            chat.messages.push(msg);
            Ok(Some(ev))
        }
        StreamAction::Edit {
            message_id,
            content,
        } => {
            let trimmed = content.trim();
            if trimmed.is_empty() {
                return Err(AppError::BadRequest("message must not be empty".to_owned()));
            }
            let idx = chat
                .messages
                .iter()
                .position(|m| m.id == message_id && m.role == Role::User)
                .ok_or_else(|| AppError::NotFound("user message not found".to_owned()))?;
            chat.messages[idx].content = trimmed.to_owned();
            chat.messages.truncate(idx + 1);
            if idx == 0 && chat.title == "New chat" {
                chat.title = derive_title(trimmed);
            }
            Ok(Some(json!({
                "id": chat.messages[idx].id,
                "html": markdown::render(trimmed),
                "raw": trimmed,
                "attachments": chat.messages[idx].attachments,
                "created_at": chat.messages[idx].created_at,
            })))
        }
        StreamAction::Retry { message_id } => {
            let idx = chat
                .messages
                .iter()
                .position(|m| m.id == message_id)
                .ok_or_else(|| AppError::NotFound("message not found".to_owned()))?;
            let keep = if chat.messages[idx].role == Role::User {
                idx + 1
            } else {
                idx
            };
            chat.messages.truncate(keep);
            if !chat.messages.iter().any(|m| m.role == Role::User) {
                return Err(AppError::BadRequest(
                    "nothing to retry without a user prompt".to_owned(),
                ));
            }
            Ok(None)
        }
    }
}

async fn persist_assistant(
    state: &AppState,
    user_id: Option<&str>,
    chat: &mut Chat,
    id: &str,
    model_name: &str,
    content: &str,
    reasoning: &str,
) {
    let Some(user_id) = user_id else { return };
    if content.is_empty() && reasoning.is_empty() {
        return;
    }
    chat.messages.push(make_assistant_msg(
        id.to_owned(),
        model_name,
        content.to_owned(),
        reasoning.to_owned(),
    ));
    chat.updated_at = now_millis();
    let _ = state.storage().save_chat(user_id, chat).await;
}

async fn send_render(
    tx: &mpsc::Sender<Result<Bytes, Infallible>>,
    content: &str,
    reasoning: &str,
    transcript_bytes: usize,
) -> bool {
    send_ndjson(
        tx,
        &json!({
            "type": "render",
            "html": markdown::render(content),
            "reasoning": reasoning,
            "estimated_tokens": (transcript_bytes + content.len()).div_ceil(4),
        }),
    )
    .await
}

async fn send_ndjson(tx: &mpsc::Sender<Result<Bytes, Infallible>>, val: &Value) -> bool {
    let mut vec = serde_json::to_vec(val).unwrap_or_default();
    vec.push(b'\n');
    tx.send(Ok(Bytes::from(vec))).await.is_ok()
}

fn derive_title(prompt: &str) -> String {
    prompt
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(|l| l.chars().take(48).collect::<String>())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "New chat".to_owned())
}
