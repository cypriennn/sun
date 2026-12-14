use super::{
    extract::{classify_stored_file, extract_document_text, extracted_cache_path, file_updated_at},
    mime::{detect_image_mime, guess_non_image_mime, sanitize_filename, unique_filename},
};
use crate::{
    domain::{AttachmentKind, SharedFile},
    error::AppError,
    storage::{Storage, new_id, now_millis},
};
use axum::extract::Multipart;
use sha2::{Digest, Sha256};
use std::{collections::HashSet, path::Path};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

struct ExistingFile {
    name: String,
    size: u64,
    updated_at: u64,
    hash: Option<[u8; 32]>,
}

async fn load_existing_files(
    shared_dir: &Path,
) -> Result<(Vec<ExistingFile>, HashSet<String>), AppError> {
    let mut existing = Vec::new();
    let mut used = HashSet::new();
    let mut dir = tokio::fs::read_dir(shared_dir).await?;
    while let Some(entry) = dir.next_entry().await? {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let meta = entry.metadata().await?;
        if !meta.is_file() {
            continue;
        }
        used.insert(name.clone());
        existing.push(ExistingFile {
            name,
            size: meta.len(),
            updated_at: file_updated_at(&meta),
            hash: None,
        });
    }
    Ok((existing, used))
}

async fn hash_file(path: &Path) -> Result<[u8; 32], AppError> {
    let mut file = tokio::fs::File::open(path).await?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0_u8; 16_384];
    loop {
        let n = file.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().into())
}

async fn entry_hash(shared_dir: &Path, entry: &mut ExistingFile) -> Result<[u8; 32], AppError> {
    if let Some(hash) = entry.hash {
        return Ok(hash);
    }
    let hash = hash_file(&shared_dir.join(&entry.name)).await?;
    entry.hash = Some(hash);
    Ok(hash)
}

async fn find_duplicate(
    shared_dir: &Path,
    existing: &mut [ExistingFile],
    preferred_name: &str,
    size: u64,
    digest: &[u8; 32],
) -> Result<Option<(String, u64, u64)>, AppError> {
    let preferred_idx = existing
        .iter()
        .position(|e| e.size == size && e.name == preferred_name);
    if let Some(idx) = preferred_idx
        && entry_hash(shared_dir, &mut existing[idx]).await? == *digest
    {
        let e = &existing[idx];
        return Ok(Some((e.name.clone(), e.size, e.updated_at)));
    }
    for (idx, entry) in existing.iter_mut().enumerate() {
        if Some(idx) == preferred_idx || entry.size != size {
            continue;
        }
        if entry_hash(shared_dir, entry).await? == *digest {
            return Ok(Some((entry.name.clone(), entry.size, entry.updated_at)));
        }
    }
    Ok(None)
}

pub async fn upload_multipart(
    storage: &Storage,
    user_id: &str,
    chat_id: &str,
    max_file_size: u64,
    mut multipart: Multipart,
) -> Result<Vec<SharedFile>, AppError> {
    let _ = storage.get_chat(user_id, chat_id).await?;
    let shared_dir = storage.shared_dir(user_id, chat_id)?;
    let extracted_dir = storage.extracted_dir(user_id, chat_id)?;
    tokio::fs::create_dir_all(&shared_dir).await?;
    tokio::fs::create_dir_all(&extracted_dir).await?;

    let (mut existing, mut used_names) = load_existing_files(&shared_dir).await?;
    let mut uploaded = Vec::new();

    while let Some(mut field) = multipart.next_field().await? {
        let Some(raw_name) = field.file_name().map(str::to_owned) else {
            continue;
        };
        let safe_name = sanitize_filename(&raw_name)?;
        let declared_mime = field.content_type().map(str::to_owned);

        let tmp_path = shared_dir.join(format!(".upload.{}.tmp", new_id()));
        let mut file = tokio::fs::File::create(&tmp_path).await?;
        let mut size: u64 = 0;
        let mut head = Vec::with_capacity(64);
        let mut hasher = Sha256::new();

        let stream_res: Result<(), AppError> = async {
            while let Some(chunk) = field.chunk().await? {
                size = size.saturating_add(chunk.len() as u64);
                if size > max_file_size {
                    return Err(AppError::PayloadTooLarge(format!(
                        "file '{safe_name}' exceeds maximum allowed size of {max_file_size} bytes"
                    )));
                }
                if head.len() < 64 {
                    let take = (64 - head.len()).min(chunk.len());
                    head.extend_from_slice(&chunk[..take]);
                }
                hasher.update(&chunk);
                file.write_all(&chunk).await?;
            }
            file.flush().await?;
            Ok(())
        }
        .await;

        drop(file);
        if let Err(err) = stream_res {
            let _ = tokio::fs::remove_file(&tmp_path).await;
            return Err(err);
        }

        let digest: [u8; 32] = hasher.finalize().into();
        let duplicate =
            match find_duplicate(&shared_dir, &mut existing, &safe_name, size, &digest).await {
                Ok(found) => found,
                Err(err) => {
                    let _ = tokio::fs::remove_file(&tmp_path).await;
                    return Err(err);
                }
            };
        if let Some((dup_name, dup_size, dup_updated_at)) = duplicate {
            let _ = tokio::fs::remove_file(&tmp_path).await;
            if !uploaded.iter().any(|f: &SharedFile| f.name == dup_name) {
                let (mime_type, kind) =
                    classify_stored_file(&dup_name, &head, &extracted_dir).await;
                uploaded.push(SharedFile {
                    name: dup_name,
                    mime_type,
                    size: dup_size,
                    kind,
                    updated_at: dup_updated_at,
                });
            }
            continue;
        }

        let final_name = unique_filename(&safe_name, &used_names);
        let final_path = shared_dir.join(&final_name);
        if let Err(err) = tokio::fs::rename(&tmp_path, &final_path).await {
            let _ = tokio::fs::remove_file(&tmp_path).await;
            return Err(err.into());
        }

        let cache_path = extracted_cache_path(&extracted_dir, &final_name);
        let (mime_type, kind) = if let Some(img_mime) =
            detect_image_mime(&final_name, declared_mime.as_deref(), &head)
        {
            let _ = tokio::fs::remove_file(&cache_path).await;
            (img_mime, AttachmentKind::Image)
        } else {
            let mime = guess_non_image_mime(&final_name, declared_mime.as_deref());
            if let Some(text) = extract_document_text(&final_path).await {
                let tmp_txt = extracted_dir.join(format!(".ext.{}.tmp", new_id()));
                tokio::fs::write(&tmp_txt, text.as_bytes()).await?;
                tokio::fs::rename(&tmp_txt, &cache_path).await?;
                (mime, AttachmentKind::Document)
            } else {
                let _ = tokio::fs::remove_file(&cache_path).await;
                (mime, AttachmentKind::File)
            }
        };

        let updated_at = now_millis();
        used_names.insert(final_name.clone());
        existing.push(ExistingFile {
            name: final_name.clone(),
            size,
            updated_at,
            hash: Some(digest),
        });
        uploaded.push(SharedFile {
            name: final_name,
            mime_type,
            size,
            kind,
            updated_at,
        });
    }

    if uploaded.is_empty() {
        return Err(AppError::BadRequest("no files provided".to_owned()));
    }

    Ok(uploaded)
}
