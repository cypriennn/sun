mod extract;
mod mime;
#[cfg(test)]
mod tests;
mod upload;

pub use extract::extract_document_text;
pub use mime::{detect_image_mime, guess_non_image_mime, sanitize_filename};
pub use upload::upload_multipart;

use crate::{
    domain::{Attachment, AttachmentKind, Message, SharedFile},
    error::AppError,
    llm::{LlmContentPart, PreparedMessage},
    storage::Storage,
};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use extract::{classify_stored_file, extracted_cache_path, file_updated_at, read_head};

pub async fn list_shared_files(
    storage: &Storage,
    user_id: &str,
    chat_id: &str,
) -> Result<Vec<SharedFile>, AppError> {
    let shared_dir = storage.shared_dir(user_id, chat_id)?;
    let extracted_dir = storage.extracted_dir(user_id, chat_id)?;
    let mut dir = match tokio::fs::read_dir(&shared_dir).await {
        Ok(d) => d,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(AppError::Internal(e.to_string())),
    };

    let mut items = Vec::new();
    while let Some(entry) = dir.next_entry().await? {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let meta = entry.metadata().await?;
        if !meta.is_file() {
            continue;
        }
        let head = read_head(&entry.path()).await;
        let updated_at = file_updated_at(&meta);
        let (mime_type, kind) = classify_stored_file(&name, &head, &extracted_dir).await;

        items.push(SharedFile {
            name,
            mime_type,
            size: meta.len(),
            kind,
            updated_at,
        });
    }

    items.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok(items)
}

pub async fn resolve_shared_file_attachment(
    storage: &Storage,
    user_id: &str,
    chat_id: &str,
    raw_name: &str,
) -> Result<Attachment, AppError> {
    let safe_name = sanitize_filename(raw_name)?;
    let path = storage.shared_dir(user_id, chat_id)?.join(&safe_name);
    let meta = tokio::fs::metadata(&path)
        .await
        .map_err(|_| AppError::NotFound(format!("shared file '{safe_name}' not found")))?;
    let head = read_head(&path).await;
    let extracted_dir = storage.extracted_dir(user_id, chat_id)?;
    let (mime_type, kind) = classify_stored_file(&safe_name, &head, &extracted_dir).await;

    Ok(Attachment {
        name: safe_name,
        mime_type,
        size: meta.len(),
        kind,
    })
}

pub async fn read_shared_file(
    storage: &Storage,
    user_id: &str,
    chat_id: &str,
    raw_name: &str,
) -> Result<(String, String, Vec<u8>), AppError> {
    let _ = storage.get_chat(user_id, chat_id).await?;
    let safe_name = sanitize_filename(raw_name)?;
    if safe_name != raw_name {
        return Err(AppError::BadRequest("invalid file name".to_owned()));
    }
    let path = storage.shared_dir(user_id, chat_id)?.join(&safe_name);
    let bytes = tokio::fs::read(&path)
        .await
        .map_err(|_| AppError::NotFound("file not found".to_owned()))?;
    let head = &bytes[..bytes.len().min(64)];
    let mime = detect_image_mime(&safe_name, None, head)
        .unwrap_or_else(|| guess_non_image_mime(&safe_name, None));
    Ok((safe_name, mime, bytes))
}

pub async fn delete_shared_file(
    storage: &Storage,
    user_id: &str,
    chat_id: &str,
    raw_name: &str,
) -> Result<(), AppError> {
    let _ = storage.get_chat(user_id, chat_id).await?;
    let safe_name = sanitize_filename(raw_name)?;
    if safe_name != raw_name {
        return Err(AppError::BadRequest("invalid file name".to_owned()));
    }
    let shared_path = storage.shared_dir(user_id, chat_id)?.join(&safe_name);
    let cache_path = extracted_cache_path(&storage.extracted_dir(user_id, chat_id)?, &safe_name);
    let _ = tokio::fs::remove_file(&cache_path).await;
    match tokio::fs::remove_file(&shared_path).await {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            Err(AppError::NotFound("file not found".to_owned()))
        }
        Err(e) => Err(AppError::Internal(e.to_string())),
    }
}

pub async fn prepare_messages(
    storage: &Storage,
    user_id: &str,
    chat_id: &str,
    messages: &[Message],
) -> Vec<PreparedMessage> {
    let (Ok(shared_dir), Ok(extracted_dir)) = (
        storage.shared_dir(user_id, chat_id),
        storage.extracted_dir(user_id, chat_id),
    ) else {
        return Vec::new();
    };

    let mut out = Vec::with_capacity(messages.len());
    for msg in messages {
        if msg.attachments.is_empty() {
            out.push(PreparedMessage {
                role: msg.role,
                text: msg.content.clone(),
                parts: Vec::new(),
                reasoning_items: msg.reasoning_items.clone(),
                tool_calls: msg.tool_calls.clone(),
                tool_call_id: msg.tool_call_id.clone(),
            });
            continue;
        }

        let mut parts = Vec::with_capacity(msg.attachments.len() + 1);
        for att in &msg.attachments {
            let file_path = shared_dir.join(&att.name);
            match att.kind {
                AttachmentKind::Image => {
                    if let Ok(bytes) = tokio::fs::read(&file_path).await {
                        let b64 = BASE64.encode(&bytes);
                        parts.push(LlmContentPart::ImageUrl(format!(
                            "data:{};base64,{b64}",
                            att.mime_type
                        )));
                    }
                }
                AttachmentKind::Document => {
                    let cache = extracted_cache_path(&extracted_dir, &att.name);
                    let text = match tokio::fs::read_to_string(&cache).await {
                        Ok(t) => Some(t),
                        Err(_) => extract_document_text(&file_path).await,
                    };
                    if let Some(t) = text {
                        parts.push(LlmContentPart::Text(format!("[File: {}]\n{t}", att.name)));
                    }
                }
                AttachmentKind::File => {
                    parts.push(LlmContentPart::Text(format!(
                        "[Shared file: {} ({}, {} bytes)]",
                        att.name, att.mime_type, att.size
                    )));
                }
            }
        }
        if !msg.content.is_empty() {
            parts.push(LlmContentPart::Text(msg.content.clone()));
        }

        out.push(PreparedMessage {
            role: msg.role,
            text: String::new(),
            parts,
            reasoning_items: msg.reasoning_items.clone(),
            tool_calls: msg.tool_calls.clone(),
            tool_call_id: msg.tool_call_id.clone(),
        });
    }
    out
}
