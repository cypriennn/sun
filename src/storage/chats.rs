use super::{Storage, UserIndex, new_id, now_millis, sanitize_folder};
use crate::{
    domain::{Chat, ChatSummary, Role, SearchScope},
    error::AppError,
};
use serde::Serialize;
use std::{cmp::Reverse, collections::BTreeMap};

#[derive(Clone, Debug, Serialize)]
pub struct SidebarData {
    pub folders: Vec<String>,
    pub chats: Vec<ChatSummary>,
    pub folder_search: BTreeMap<String, SearchScope>,
}

#[derive(Clone, Debug, Serialize)]
pub struct SearchHit {
    pub chat_id: String,
    pub chat_title: String,
    pub source: String,
    pub snippet: String,
}

impl Storage {
    pub(super) async fn ensure_index(&self, user_id: &str) -> Result<UserIndex, AppError> {
        if let Some(existing) = self
            .indices
            .read()
            .map_err(|_| AppError::Internal("index lock poisoned".to_owned()))?
            .get(user_id)
            .cloned()
        {
            return Ok(existing);
        }

        let idx_path = self.user_dir(user_id)?.join("index.json");
        let mut loaded = match Self::read_json::<UserIndex>(&idx_path).await? {
            Some(idx) => idx,
            None => self.rebuild_index(user_id).await?,
        };
        loaded.chats.sort_by_key(|a| Reverse(a.updated_at));

        self.indices
            .write()
            .map_err(|_| AppError::Internal("index lock poisoned".to_owned()))?
            .insert(user_id.to_owned(), loaded.clone());
        Ok(loaded)
    }

    async fn rebuild_index(&self, user_id: &str) -> Result<UserIndex, AppError> {
        let chats_dir = self.user_dir(user_id)?.join("chats");
        let mut index = UserIndex::default();
        let mut dir = match tokio::fs::read_dir(&chats_dir).await {
            Ok(d) => d,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(index),
            Err(e) => return Err(AppError::Internal(e.to_string())),
        };
        while let Some(entry) = dir.next_entry().await? {
            if let Some(chat) = Self::read_json::<Chat>(&entry.path().join("chat.json")).await? {
                if let Some(folder) = &chat.folder {
                    index.folders.insert(folder.clone());
                }
                index.chats.push(ChatSummary {
                    id: chat.id,
                    title: chat.title,
                    profile: chat.profile,
                    folder: chat.folder,
                    updated_at: chat.updated_at,
                });
            }
        }
        index.chats.sort_by_key(|a| Reverse(a.updated_at));
        Ok(index)
    }

    pub(super) async fn persist_index(
        &self,
        user_id: &str,
        index: UserIndex,
    ) -> Result<(), AppError> {
        let path = self.user_dir(user_id)?.join("index.json");
        Self::write_json_atomic(&path, &index).await?;
        self.indices
            .write()
            .map_err(|_| AppError::Internal("index lock poisoned".to_owned()))?
            .insert(user_id.to_owned(), index);
        Ok(())
    }

    pub async fn list_sidebar(&self, user_id: &str) -> Result<SidebarData, AppError> {
        let _guard = self.mutation_guard(user_id).await;
        let idx = self.ensure_index(user_id).await?;
        Ok(SidebarData {
            folders: idx.folders.into_iter().collect(),
            folder_search: idx.folder_search,
            chats: idx.chats,
        })
    }

    pub async fn create_chat(
        &self,
        user_id: &str,
        profile: Option<String>,
        model: String,
        reasoning: Option<String>,
        folder: Option<String>,
    ) -> Result<Chat, AppError> {
        let folder = folder
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(sanitize_folder)
            .transpose()?;
        let chat = Chat {
            folder,
            ..Chat::new(profile, model, reasoning)
        };
        self.save_chat(user_id, &chat).await?;
        Ok(chat)
    }

    pub async fn get_chat(&self, user_id: &str, chat_id: &str) -> Result<Chat, AppError> {
        Self::read_json(&self.chat_path(user_id, chat_id)?)
            .await?
            .ok_or_else(|| AppError::NotFound("chat not found".to_owned()))
    }

    pub async fn fork_chat(
        &self,
        user_id: &str,
        mut chat: Chat,
        through: &str,
    ) -> Result<ChatSummary, AppError> {
        let at = chat
            .messages
            .iter()
            .position(|msg| msg.id == through && matches!(msg.role, Role::User | Role::Assistant))
            .ok_or_else(|| AppError::NotFound("message not found".to_owned()))?;
        let tail = chat.messages[at + 1..]
            .iter()
            .take_while(|msg| msg.role == Role::Tool)
            .count();
        chat.messages.truncate(at + 1 + tail);
        let source = self.chat_dir(user_id, &chat.id)?;
        chat.id = new_id();
        chat.title = format!("Fork: {}", chat.title.chars().take(74).collect::<String>());
        chat.created_at = now_millis();
        chat.updated_at = chat.created_at;
        let dest = self.chat_dir(user_id, &chat.id)?;
        let result = async {
            for name in ["shared", "extracted"] {
                let mut entries = match tokio::fs::read_dir(source.join(name)).await {
                    Ok(entries) => entries,
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(err) => return Err(err.into()),
                };
                let dir = dest.join(name);
                tokio::fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(&dir)
                    .await?;
                while let Some(entry) = entries.next_entry().await? {
                    if !entry.file_name().as_encoded_bytes().starts_with(b".")
                        && entry.file_type().await?.is_file()
                    {
                        tokio::fs::copy(entry.path(), dir.join(entry.file_name())).await?;
                    }
                }
            }
            self.save_chat(user_id, &chat).await
        }
        .await;
        if let Err(err) = result {
            let _ = tokio::fs::remove_dir_all(dest).await;
            return Err(err);
        }
        Ok(ChatSummary {
            id: chat.id,
            title: chat.title,
            profile: chat.profile,
            folder: chat.folder,
            updated_at: chat.updated_at,
        })
    }

    pub async fn save_chat(&self, user_id: &str, chat: &Chat) -> Result<(), AppError> {
        let _guard = self.mutation_guard(user_id).await;
        Self::write_json_atomic(&self.chat_path(user_id, &chat.id)?, chat).await?;
        let mut idx = self.ensure_index(user_id).await?;
        if let Some(folder) = &chat.folder {
            idx.folders.insert(folder.clone());
        }
        let summary = ChatSummary {
            id: chat.id.clone(),
            title: chat.title.clone(),
            profile: chat.profile.clone(),
            folder: chat.folder.clone(),
            updated_at: chat.updated_at,
        };
        if let Some(existing) = idx.chats.iter_mut().find(|c| c.id == chat.id) {
            *existing = summary;
        } else {
            idx.chats.push(summary);
        }
        idx.chats.sort_by_key(|a| Reverse(a.updated_at));
        self.persist_index(user_id, idx).await
    }

    pub async fn delete_chat(&self, user_id: &str, chat_id: &str) -> Result<(), AppError> {
        let _guard = self.mutation_guard(user_id).await;
        self.get_chat(user_id, chat_id).await?;
        match tokio::fs::remove_dir_all(self.chat_dir(user_id, chat_id)?).await {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(AppError::Internal(e.to_string())),
        }
        let mut idx = self.ensure_index(user_id).await?;
        idx.chats.retain(|c| c.id != chat_id);
        self.persist_index(user_id, idx).await
    }

    pub async fn search_other_chats(
        &self,
        user_id: &str,
        current_chat_id: &str,
        folder: Option<&str>,
        profile: (&str, bool),
        query: &str,
    ) -> Result<Vec<SearchHit>, AppError> {
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return Ok(Vec::new());
        }
        let (profile_id, include_untagged) = profile;
        let idx = self.ensure_index(user_id).await?;
        let mut hits = Vec::new();

        for summary in &idx.chats {
            let profile_matches = summary.profile.as_deref() == Some(profile_id)
                || (include_untagged && summary.profile.is_none());
            if summary.id == current_chat_id
                || !profile_matches
                || folder.is_some_and(|name| summary.folder.as_deref() != Some(name))
            {
                continue;
            }
            if let Ok(chat) = self.get_chat(user_id, &summary.id).await {
                for msg in &chat.messages {
                    if let Some(snippet) = match_snippet(&msg.content, &needle) {
                        hits.push(SearchHit {
                            chat_id: chat.id.clone(),
                            chat_title: chat.title.clone(),
                            source: format!("{:?}", msg.role).to_lowercase(),
                            snippet,
                        });
                        if hits.len() >= 10 {
                            return Ok(hits);
                        }
                    }
                }
            }
            if let Ok(ext_dir) = self.extracted_dir(user_id, &summary.id)
                && let Ok(mut rd) = tokio::fs::read_dir(ext_dir).await
            {
                while let Ok(Some(entry)) = rd.next_entry().await {
                    let fname = entry.file_name().to_string_lossy().into_owned();
                    if !fname.ends_with(".txt") || fname.starts_with('.') {
                        continue;
                    }
                    if let Ok(text) = tokio::fs::read_to_string(entry.path()).await
                        && let Some(snippet) = match_snippet(&text, &needle)
                    {
                        let orig = fname.strip_suffix(".txt").unwrap_or(&fname);
                        hits.push(SearchHit {
                            chat_id: summary.id.clone(),
                            chat_title: summary.title.clone(),
                            source: format!("file:{orig}"),
                            snippet,
                        });
                        if hits.len() >= 10 {
                            return Ok(hits);
                        }
                    }
                }
            }
        }
        Ok(hits)
    }
}

fn match_snippet(haystack: &str, needle_lower: &str) -> Option<String> {
    let lower = haystack.to_lowercase();
    let byte_pos = lower.find(needle_lower)?;
    let char_pos = lower[..byte_pos].chars().count();
    let start = char_pos.saturating_sub(60);
    let snippet: String = haystack.chars().skip(start).take(200).collect();
    Some(snippet.trim().to_owned())
}
