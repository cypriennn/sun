use super::Storage;
use crate::{
    domain::{BuiltinTool, UserRuntime},
    error::AppError,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct TokenUsageRecord {
    #[serde(default)]
    total_tokens: u64,
    #[serde(default)]
    unreported: bool,
    #[serde(default)]
    pending: u64,
}

impl Storage {
    pub async fn get_user_runtime(&self, user_id: &str) -> Result<UserRuntime, AppError> {
        let path = self.user_dir(user_id)?.join("runtime.json");
        Ok(Self::read_json(&path).await?.unwrap_or_default())
    }

    pub async fn check_token_limit(
        &self,
        user_id: &str,
        limit: Option<u64>,
    ) -> Result<(), AppError> {
        let Some(limit) = limit else {
            return Ok(());
        };
        let path = self.user_dir(user_id)?.join("usage.json");
        let usage = Self::read_json::<TokenUsageRecord>(&path)
            .await?
            .unwrap_or_default();
        if usage.unreported || usage.pending > 0 {
            return Err(AppError::TooManyRequests("token usage is unavailable for a previous request; quota enforcement requires provider usage reporting".to_owned()));
        }
        if usage.total_tokens >= limit {
            return Err(AppError::TooManyRequests(
                "token allowance exhausted".to_owned(),
            ));
        }
        Ok(())
    }

    pub async fn begin_token_usage(&self, user_id: &str) -> Result<(), AppError> {
        let _guard = self.mutation_guard(user_id).await;
        let path = self.user_dir(user_id)?.join("usage.json");
        let mut record = Self::read_json::<TokenUsageRecord>(&path)
            .await?
            .unwrap_or_default();
        record.pending = record.pending.saturating_add(1);
        Self::write_json_atomic(&path, &record).await
    }

    pub async fn record_token_usage(
        &self,
        user_id: &str,
        delta: Option<u64>,
    ) -> Result<(), AppError> {
        let _guard = self.mutation_guard(user_id).await;
        let path = self.user_dir(user_id)?.join("usage.json");
        let mut record = Self::read_json::<TokenUsageRecord>(&path)
            .await?
            .unwrap_or_default();
        record.total_tokens = record.total_tokens.saturating_add(delta.unwrap_or(0));
        record.unreported |= delta.is_none();
        record.pending = record.pending.saturating_sub(1);
        Self::write_json_atomic(&path, &record).await
    }

    pub async fn set_active_profile(
        &self,
        user_id: &str,
        profile_id: String,
    ) -> Result<UserRuntime, AppError> {
        let _guard = self.mutation_guard(user_id).await;
        let mut runtime = self.get_user_runtime(user_id).await?;
        runtime.active_profile = Some(profile_id);
        let path = self.user_dir(user_id)?.join("runtime.json");
        Self::write_json_atomic(&path, &runtime).await?;
        Ok(runtime)
    }

    pub async fn update_preferences(
        &self,
        user_id: &str,
        profile_id: &str,
        model: Option<String>,
        reasoning: Option<Option<String>>,
    ) -> Result<UserRuntime, AppError> {
        let _guard = self.mutation_guard(user_id).await;
        let mut runtime = self.get_user_runtime(user_id).await?;
        let entry = runtime.profiles.entry(profile_id.to_owned()).or_default();
        if let Some(m) = model {
            entry.last_model = Some(m);
        }
        if let Some(r) = reasoning {
            entry.last_reasoning = r;
        }
        let path = self.user_dir(user_id)?.join("runtime.json");
        Self::write_json_atomic(&path, &runtime).await?;
        Ok(runtime)
    }

    pub async fn update_mcp_state(
        &self,
        user_id: &str,
        profile_id: &str,
        server_name: &str,
        enabled: Option<bool>,
        auth_key: Option<Option<String>>,
    ) -> Result<(), AppError> {
        let _guard = self.mutation_guard(user_id).await;
        let mut runtime = self.get_user_runtime(user_id).await?;
        if let Some(en) = enabled {
            runtime
                .profiles
                .entry(profile_id.to_owned())
                .or_default()
                .mcp_enabled
                .insert(server_name.to_owned(), en);
        }
        if let Some(key) = auth_key {
            match key {
                Some(k) => {
                    runtime.mcp_auth_keys.insert(server_name.to_owned(), k);
                }
                None => {
                    runtime.mcp_auth_keys.remove(server_name);
                }
            }
        }
        let path = self.user_dir(user_id)?.join("runtime.json");
        Self::write_json_atomic(&path, &runtime).await
    }

    pub async fn update_tool_state(
        &self,
        user_id: &str,
        profile_id: &str,
        tool: BuiltinTool,
        enabled: bool,
    ) -> Result<(), AppError> {
        let _guard = self.mutation_guard(user_id).await;
        let mut runtime = self.get_user_runtime(user_id).await?;
        runtime
            .profiles
            .entry(profile_id.to_owned())
            .or_default()
            .tools
            .insert(tool.name().to_owned(), enabled);
        let path = self.user_dir(user_id)?.join("runtime.json");
        Self::write_json_atomic(&path, &runtime).await
    }
}
