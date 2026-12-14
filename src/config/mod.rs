mod effective;
mod schema;
#[cfg(test)]
mod tests;
mod validate;

pub use effective::{EffectiveConfig, LlmEndpoint, ProfileSummary};
pub use schema::{
    AuthConfig, BrandingConfig, Config, DEFAULT_LLM_API_KEY_ENV, DEFAULT_PROFILE_ID, FilesConfig,
    LlmConfig, McpOAuthConfig, McpOAuthPatch, McpServerConfig, McpServerPatch, ModelConfig,
    ModelTags, ProfileConfig, PromptsConfig, Secrets,
};

use crate::error::AppError;
use std::path::Path;

impl Config {
    pub fn parse_toml(raw: &str) -> Result<Self, AppError> {
        let cfg: Self = toml::from_str(raw)
            .map_err(|e| AppError::BadRequest(format!("invalid config: {e}")))?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn load_sync(path: &Path) -> Result<Self, AppError> {
        let raw = std::fs::read_to_string(path)
            .map_err(|e| AppError::Internal(format!("failed reading {}: {e}", path.display())))?;
        Self::parse_toml(&raw)
    }

    pub async fn load(path: &Path) -> Result<Self, AppError> {
        let raw = tokio::fs::read_to_string(path)
            .await
            .map_err(|e| AppError::Internal(format!("failed reading {}: {e}", path.display())))?;
        Self::parse_toml(&raw)
    }
}

pub(super) fn clean_opt(s: Option<&str>) -> Option<&str> {
    s.map(str::trim).filter(|v| !v.is_empty())
}
