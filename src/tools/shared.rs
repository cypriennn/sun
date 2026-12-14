use super::{BuiltinOutcome, parse_json_args};
use crate::{config::EffectiveConfig, error::AppError, files, state::AppState, storage::new_id};
use serde::Deserialize;
use serde_json::json;

#[derive(Deserialize)]
struct SharedArgs {
    action: String,
    #[serde(default)]
    filename: Option<String>,
    #[serde(default)]
    content: Option<String>,
}

pub(super) async fn execute_shared(
    state: &AppState,
    cfg: &EffectiveConfig,
    user_id: &str,
    chat_id: &str,
    raw_args: &str,
) -> Result<BuiltinOutcome, AppError> {
    let args: SharedArgs = parse_json_args(raw_args)?;
    let storage = state.storage();

    match args.action.trim() {
        "list" => {
            let items = files::list_shared_files(storage, user_id, chat_id).await?;
            Ok(BuiltinOutcome {
                output: serde_json::to_string(&items)?,
                shared_changed: false,
            })
        }
        "read" => {
            let raw_name = args
                .filename
                .as_deref()
                .ok_or_else(|| AppError::BadRequest("filename is required for read".to_owned()))?;
            let safe_name = files::sanitize_filename(raw_name)?;
            let shared_path = storage.shared_dir(user_id, chat_id)?.join(&safe_name);
            let meta = tokio::fs::metadata(&shared_path)
                .await
                .map_err(|_| AppError::NotFound(format!("file '{safe_name}' not found")))?;

            let cache_path = storage
                .extracted_dir(user_id, chat_id)?
                .join(format!("{safe_name}.txt"));
            let extracted = match tokio::fs::read_to_string(&cache_path).await {
                Ok(t) => Some(t),
                Err(_) => files::extract_document_text(&shared_path).await,
            };

            let output = match extracted {
                Some(text) => {
                    let count = text.chars().count();
                    if count > 120_000 {
                        let head: String = text.chars().take(120_000).collect();
                        format!("{head}\n\n[Truncated at 120000 characters out of {count}]")
                    } else {
                        text
                    }
                }
                None => json!({
                    "name": safe_name,
                    "size": meta.len(),
                    "note": "binary or image file without extracted text"
                })
                .to_string(),
            };

            Ok(BuiltinOutcome {
                output,
                shared_changed: false,
            })
        }
        "write" => {
            let raw_name = args
                .filename
                .as_deref()
                .ok_or_else(|| AppError::BadRequest("filename is required for write".to_owned()))?;
            let safe_name = files::sanitize_filename(raw_name)?;
            let content = args.content.unwrap_or_default();
            if content.len() as u64 > cfg.max_file_size {
                return Err(AppError::PayloadTooLarge(format!(
                    "content exceeds max_file_size ({} bytes)",
                    cfg.max_file_size
                )));
            }

            let shared_dir = storage.shared_dir(user_id, chat_id)?;
            let extracted_dir = storage.extracted_dir(user_id, chat_id)?;
            tokio::fs::create_dir_all(&shared_dir).await?;
            tokio::fs::create_dir_all(&extracted_dir).await?;

            let tmp_file = shared_dir.join(format!(".write.{}.tmp", new_id()));
            tokio::fs::write(&tmp_file, content.as_bytes()).await?;
            let final_path = shared_dir.join(&safe_name);
            tokio::fs::rename(&tmp_file, &final_path).await?;

            let cache_path = extracted_dir.join(format!("{safe_name}.txt"));
            if files::detect_image_mime(&safe_name, None, content.as_bytes()).is_some() {
                let _ = tokio::fs::remove_file(&cache_path).await;
            } else {
                let tmp_txt = extracted_dir.join(format!(".ext.{}.tmp", new_id()));
                tokio::fs::write(&tmp_txt, content.as_bytes()).await?;
                tokio::fs::rename(&tmp_txt, &cache_path).await?;
            }

            Ok(BuiltinOutcome {
                output: json!({ "written": safe_name, "bytes": content.len() }).to_string(),
                shared_changed: true,
            })
        }
        "delete" => {
            let raw_name = args.filename.as_deref().ok_or_else(|| {
                AppError::BadRequest("filename is required for delete".to_owned())
            })?;
            let safe_name = files::sanitize_filename(raw_name)?;
            files::delete_shared_file(storage, user_id, chat_id, &safe_name).await?;
            Ok(BuiltinOutcome {
                output: json!({ "deleted": safe_name }).to_string(),
                shared_changed: true,
            })
        }
        other => Err(AppError::BadRequest(format!(
            "unsupported shared action '{other}'"
        ))),
    }
}
