use super::{Storage, UserIndex, sanitize_folder};
use crate::{domain::SearchScope, error::AppError};

impl Storage {
    pub async fn create_folder(&self, user_id: &str, name: &str) -> Result<(), AppError> {
        let _guard = self.mutation_guard(user_id).await;
        let clean = sanitize_folder(name)?;
        let mut idx = self.ensure_index(user_id).await?;
        idx.folders.insert(clean);
        self.persist_index(user_id, idx).await
    }

    pub async fn update_folder_search(
        &self,
        user_id: &str,
        name: &str,
        scope: SearchScope,
    ) -> Result<(), AppError> {
        let _guard = self.mutation_guard(user_id).await;
        let folder = sanitize_folder(name)?;
        let mut idx = self.ensure_index(user_id).await?;
        if !idx.folders.contains(&folder) {
            return Err(AppError::NotFound("folder not found".to_owned()));
        }
        if scope == SearchScope::Off {
            idx.folder_search.remove(&folder);
        } else {
            idx.folder_search.insert(folder, scope);
        }
        self.persist_index(user_id, idx).await
    }

    pub async fn folder_search_scope(
        &self,
        user_id: &str,
        folder: &str,
    ) -> Result<SearchScope, AppError> {
        let idx = self.ensure_index(user_id).await?;
        Ok(idx.folder_search.get(folder).copied().unwrap_or_default())
    }

    pub async fn rename_folder(
        &self,
        user_id: &str,
        old_name: &str,
        new_name: &str,
    ) -> Result<(), AppError> {
        let _guard = self.mutation_guard(user_id).await;
        let old_clean = sanitize_folder(old_name)?;
        let new_clean = sanitize_folder(new_name)?;
        let mut idx = self.ensure_index(user_id).await?;
        if !idx.folders.remove(&old_clean) {
            return Err(AppError::NotFound("folder not found".to_owned()));
        }
        let scope = idx.folder_search.remove(&old_clean);
        if idx.folders.insert(new_clean.clone())
            && let Some(scope) = scope
        {
            idx.folder_search.insert(new_clean.clone(), scope);
        }
        self.relocate_folder_chats(user_id, &mut idx, &old_clean, Some(new_clean))
            .await?;
        self.persist_index(user_id, idx).await
    }

    pub async fn delete_folder(&self, user_id: &str, name: &str) -> Result<(), AppError> {
        let _guard = self.mutation_guard(user_id).await;
        let clean = sanitize_folder(name)?;
        let mut idx = self.ensure_index(user_id).await?;
        idx.folders.remove(&clean);
        idx.folder_search.remove(&clean);
        self.relocate_folder_chats(user_id, &mut idx, &clean, None)
            .await?;
        self.persist_index(user_id, idx).await
    }

    async fn relocate_folder_chats(
        &self,
        user_id: &str,
        idx: &mut UserIndex,
        from: &str,
        to: Option<String>,
    ) -> Result<(), AppError> {
        let mut affected = Vec::new();
        for summary in &mut idx.chats {
            if summary.folder.as_deref() == Some(from) {
                summary.folder.clone_from(&to);
                affected.push(summary.id.clone());
            }
        }
        for chat_id in affected {
            if let Ok(mut chat) = self.get_chat(user_id, &chat_id).await {
                chat.folder.clone_from(&to);
                Self::write_json_atomic(&self.chat_path(user_id, &chat_id)?, &chat).await?;
            }
        }
        Ok(())
    }
}
