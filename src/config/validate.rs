use super::{
    AuthConfig, Config, FilesConfig, LlmConfig, McpServerConfig, ModelConfig, ProfileConfig,
    clean_opt,
    effective::{finalize_mcp_server, merge_mcp_patch},
};
use crate::error::AppError;

fn is_http_url(url: &str) -> bool {
    let u = url.trim();
    u.starts_with("http://") || u.starts_with("https://")
}

fn is_valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 32
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn is_valid_env_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn has_forbidden_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    ["secret", "api_key", "apikey", "password", "token", "bearer"]
        .iter()
        .any(|needle| lower.contains(needle))
}

fn validate_models(models: &[ModelConfig]) -> Result<(), AppError> {
    for model in models {
        if model.id.trim().is_empty() {
            return Err(AppError::BadRequest(
                "model id must not be empty".to_owned(),
            ));
        }
        if model.tags.extra.keys().any(|k| has_forbidden_key(k)) {
            return Err(AppError::BadRequest(
                "secrets are forbidden in config.toml".to_owned(),
            ));
        }
    }
    Ok(())
}

fn validate_llm_layer(llm: &LlmConfig, scope: &str) -> Result<(), AppError> {
    if let Some(url) = &llm.base_url
        && !is_http_url(url)
    {
        return Err(AppError::BadRequest(format!(
            "{scope} llm.base_url must start with http:// or https://"
        )));
    }
    if let Some(env) = &llm.api_key_env {
        let trimmed = env.trim();
        if !trimmed.is_empty() && !is_valid_env_name(trimmed) {
            return Err(AppError::BadRequest(format!(
                "{scope} llm.api_key_env must be a valid environment variable name (never put secrets in config.toml)"
            )));
        }
    }
    if let Some(m) = llm.max_m_tokens
        && (!m.is_finite() || m < 0.0)
    {
        return Err(AppError::BadRequest(format!(
            "{scope} llm.max_m_tokens must be a non-negative finite number"
        )));
    }
    if let Some(models) = &llm.models {
        validate_models(models)?;
    }
    Ok(())
}

fn validate_files_layer(files: &FilesConfig, scope: &str) -> Result<(), AppError> {
    if files.max_file_size == Some(0) {
        return Err(AppError::BadRequest(format!(
            "{scope} files.max_file_size must be greater than zero"
        )));
    }
    Ok(())
}

fn validate_tool_patterns(
    patterns: Option<&[String]>,
    server: &str,
    field: &str,
) -> Result<(), AppError> {
    if let Some(list) = patterns
        && list.iter().any(|p| p.trim().is_empty())
    {
        return Err(AppError::BadRequest(format!(
            "mcp server '{server}' {field} entries must not be empty"
        )));
    }
    Ok(())
}

fn validate_mcp_server(
    server: &McpServerConfig,
    auth: &AuthConfig,
    scope: &str,
) -> Result<(), AppError> {
    let name = server.name.as_str();
    if !is_valid_id(name) {
        return Err(AppError::BadRequest(
            "mcp server name must be 1..=32 ASCII alphanumeric, '-' or '_' characters".to_owned(),
        ));
    }
    if !is_http_url(&server.url) {
        return Err(AppError::BadRequest(format!(
            "{scope} mcp server '{name}' must use http:// or https:// streamable transport"
        )));
    }
    validate_tool_patterns(server.allowed_tools.as_deref(), name, "allowed_tools")?;
    validate_tool_patterns(server.denied_tools.as_deref(), name, "denied_tools")?;
    if let Some(oauth) = &server.oauth {
        if !auth.enabled {
            return Err(AppError::BadRequest(format!(
                "{scope} mcp server '{name}' OAuth requires OIDC sign-in"
            )));
        }
        if let Some(env) = &oauth.client_secret_env
            && !is_valid_env_name(env)
        {
            return Err(AppError::BadRequest(format!(
                "{scope} mcp server '{name}' oauth.client_secret_env must be a valid environment variable name"
            )));
        }
        let resource = reqwest::Url::parse(server.url.trim());
        let issuer = reqwest::Url::parse(&oauth.issuer_url);
        if !resource.as_ref().is_ok_and(crate::auth::secure_url)
            || !issuer.is_ok_and(|url| crate::auth::secure_url(&url) && url.query().is_none())
            || oauth
                .client_id
                .as_ref()
                .is_some_and(|id| id.trim().is_empty())
            || (oauth.client_secret_env.is_some() && oauth.client_id.is_none())
            || (oauth.client_id.is_none()
                && !auth
                    .redirect_url
                    .as_deref()
                    .is_some_and(|url| url.starts_with("https://")))
        {
            return Err(AppError::BadRequest(format!(
                "invalid OAuth configuration for MCP server '{name}': use secure URLs and either an explicit client_id or an HTTPS Sun origin for client metadata"
            )));
        }
    }
    Ok(())
}

impl Config {
    fn validate_resolved_profile(
        &self,
        scope: &str,
        profile: Option<&ProfileConfig>,
    ) -> Result<(), AppError> {
        let base_url = profile
            .and_then(|p| p.llm.base_url.as_deref())
            .or(self.llm.base_url.as_deref());
        if !base_url.is_some_and(is_http_url) {
            return Err(AppError::BadRequest(format!(
                "{scope} must configure llm.base_url (http:// or https://)"
            )));
        }

        // Validate every server explicitly declared or patched in this profile (catches typos even if filtered).
        if let Some(p) = profile {
            for (name, patch) in &p.mcp.servers {
                let merged = match self.mcp.servers.get(name) {
                    Some(base) => merge_mcp_patch(base, patch),
                    None => patch.clone(),
                };
                validate_mcp_server(&finalize_mcp_server(name, &merged), &self.auth, scope)?;
            }
        }
        for (name, patch) in self.resolved_mcp_patches(profile) {
            validate_mcp_server(&finalize_mcp_server(&name, &patch), &self.auth, scope)?;
        }
        Ok(())
    }

    pub(super) fn validate(&self) -> Result<(), AppError> {
        if self.auth.enabled
            && (!self.auth.issuer_url.as_deref().is_some_and(is_http_url)
                || clean_opt(self.auth.client_id.as_deref()).is_none()
                || !self.auth.redirect_url.as_deref().is_some_and(is_http_url)
                || self.auth.session_ttl_seconds == 0)
        {
            return Err(AppError::BadRequest(
                "auth requires valid issuer_url, client_id, redirect_url, and session_ttl_seconds when enabled"
                    .to_owned(),
            ));
        }
        if self.auth.enabled {
            let issuer =
                openidconnect::url::Url::parse(self.auth.issuer_url.as_deref().unwrap_or_default())
                    .map_err(|_| AppError::BadRequest("invalid auth.issuer_url".to_owned()))?;
            let redirect = openidconnect::url::Url::parse(
                self.auth.redirect_url.as_deref().unwrap_or_default(),
            )
            .map_err(|_| AppError::BadRequest("invalid auth.redirect_url".to_owned()))?;
            if !crate::auth::secure_url(&issuer)
                || !crate::auth::secure_url(&redirect)
                || issuer.query().is_some()
                || redirect.query().is_some()
                || redirect.path() != "/auth/callback"
                || self.auth.groups_claim.trim().is_empty()
            {
                return Err(AppError::BadRequest("OIDC URLs require HTTPS (or loopback HTTP), and redirect_url must end in /auth/callback without a query".to_owned()));
            }
        }

        validate_files_layer(&self.files, "global")?;
        validate_llm_layer(&self.llm, "global")?;
        for (name, patch) in &self.mcp.servers {
            if !is_valid_id(name) {
                return Err(AppError::BadRequest(
                    "mcp server name must be 1..=32 ASCII alphanumeric, '-' or '_' characters"
                        .to_owned(),
                ));
            }
            if let Some(url) = &patch.url
                && !is_http_url(url)
            {
                return Err(AppError::BadRequest(format!(
                    "global mcp server '{name}' must use http:// or https:// streamable transport"
                )));
            }
            if patch.oauth.is_some() && !self.auth.enabled {
                return Err(AppError::BadRequest(format!(
                    "global mcp server '{name}' OAuth requires OIDC sign-in"
                )));
            }
            validate_tool_patterns(patch.allowed_tools.as_deref(), name, "allowed_tools")?;
            validate_tool_patterns(patch.denied_tools.as_deref(), name, "denied_tools")?;
        }

        if self.profiles.is_empty() {
            self.validate_resolved_profile("global", None)?;
        } else {
            let default_count = self.profiles.values().filter(|p| p.default).count();
            if default_count > 1 {
                return Err(AppError::BadRequest(
                    "at most one profile may set default = true".to_owned(),
                ));
            }
            for (id, profile) in &self.profiles {
                if !is_valid_id(id) {
                    return Err(AppError::BadRequest(
                        "profile id must be 1..=32 ASCII alphanumeric, '-' or '_' characters"
                            .to_owned(),
                    ));
                }
                let scope = format!("profile '{id}'");
                if let Some(groups) = &profile.groups
                    && groups.iter().any(|g| g.trim().is_empty())
                {
                    return Err(AppError::BadRequest(format!(
                        "{scope} groups must not contain empty names"
                    )));
                }
                validate_files_layer(&profile.files, &scope)?;
                validate_llm_layer(&profile.llm, &scope)?;
                self.validate_resolved_profile(&scope, Some(profile))?;
            }
        }
        Ok(())
    }
}
