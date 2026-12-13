use super::{
    Config, DEFAULT_LLM_API_KEY_ENV, DEFAULT_PROFILE_ID, LlmConfig, McpOAuthConfig, McpOAuthPatch,
    McpServerConfig, McpServerPatch, ModelConfig, ModelTags, ProfileConfig, PromptsConfig,
    clean_opt, schema::default_max_file_size,
};
use crate::{
    domain::{BuiltinTool, ProfileRuntime, UserContext},
    error::AppError,
};
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct LlmEndpoint {
    pub base_url: String,
    pub api_key_env: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileSummary {
    pub id: String,
    pub name: String,
    pub default: bool,
    pub temporary_only: bool,
}

#[derive(Clone, Debug)]
pub struct ToolDefaults {
    pub current_timestamp: bool,
    pub shared: bool,
    pub ask_user: bool,
    pub search: bool,
    pub current_location: bool,
}

impl Default for ToolDefaults {
    fn default() -> Self {
        Self {
            current_timestamp: true,
            shared: true,
            ask_user: true,
            search: false,
            current_location: false,
        }
    }
}

impl ToolDefaults {
    pub fn enabled_by_default(&self, tool: BuiltinTool) -> bool {
        match tool {
            BuiltinTool::CurrentTimestamp => self.current_timestamp,
            BuiltinTool::Shared => self.shared,
            BuiltinTool::AskUser => self.ask_user,
            BuiltinTool::Search => self.search,
            BuiltinTool::CurrentLocation => self.current_location,
            BuiltinTool::ForkChat | BuiltinTool::SchedulePrompt => false,
        }
    }
}

#[derive(Clone, Debug)]
pub struct EffectiveConfig {
    pub profile_id: String,
    pub profile_name: String,
    pub is_default_profile: bool,
    pub temporary_only: bool,
    pub max_file_size: u64,
    pub llm_base_url: String,
    pub llm_api_key_env: Option<String>,
    pub max_m_tokens: Option<f64>,
    pub max_tool_rounds: Option<u32>,
    pub default_model: Option<String>,
    pub reasoning_tags: Vec<String>,
    pub models: Vec<ModelConfig>,
    pub mcp: Vec<McpServerConfig>,
    pub prompts: PromptsConfig,
    pub tools: ToolDefaults,
    pub allowed_tools: Vec<BuiltinTool>,
}

impl EffectiveConfig {
    pub fn allows_tool(&self, tool: BuiltinTool) -> bool {
        self.allowed_tools.contains(&tool)
    }

    pub fn builtin_tools<'a>(
        &'a self,
        runtime: &'a ProfileRuntime,
    ) -> impl Iterator<Item = (BuiltinTool, bool)> + 'a {
        self.allowed_tools
            .iter()
            .copied()
            .filter(|tool| tool.label().is_some())
            .map(|tool| {
                let enabled = runtime
                    .tools
                    .get(tool.name())
                    .copied()
                    .unwrap_or_else(|| self.tools.enabled_by_default(tool));
                (tool, enabled)
            })
    }

    pub fn resolve_enabled_mcp(&self, runtime: &ProfileRuntime) -> Vec<McpServerConfig> {
        self.mcp
            .iter()
            .filter(|s| {
                runtime
                    .mcp_enabled
                    .get(&s.name)
                    .copied()
                    .unwrap_or(s.enabled_by_default)
            })
            .cloned()
            .collect()
    }

    pub fn resolve_system_prompt(
        &self,
        model_id: &str,
        chat_prompt: Option<&str>,
    ) -> Option<String> {
        let model_sys = self
            .models
            .iter()
            .find(|m| m.id == model_id)
            .and_then(|m| clean_opt(m.system_prompt.as_deref()));
        let base_sys = model_sys.or_else(|| clean_opt(self.prompts.system_prompt.as_deref()));
        let sections: Vec<&str> = [
            clean_opt(self.prompts.developer_preprompt.as_deref()),
            base_sys,
            clean_opt(chat_prompt),
        ]
        .into_iter()
        .flatten()
        .collect();

        (!sections.is_empty()).then(|| sections.join("\n\n"))
    }

    pub fn max_tokens_limit(&self) -> Option<u64> {
        self.max_m_tokens
            .filter(|&m| m > 0.0 && m.is_finite())
            .map(|m| (m * 1_000_000.0) as u64)
    }
}

pub(super) fn resolve_api_key_env(
    global: &LlmConfig,
    overlay: Option<&LlmConfig>,
) -> Option<String> {
    let raw = overlay
        .and_then(|l| l.api_key_env.as_deref())
        .or(global.api_key_env.as_deref());
    match raw {
        None => Some(DEFAULT_LLM_API_KEY_ENV.to_owned()),
        Some(v) => clean_opt(Some(v)).map(str::to_owned),
    }
}

pub(super) fn merge_mcp_patch(base: &McpServerPatch, overlay: &McpServerPatch) -> McpServerPatch {
    let oauth = match (&base.oauth, &overlay.oauth) {
        (None, None) => None,
        (Some(b), None) => Some(b.clone()),
        (None, Some(o)) => Some(o.clone()),
        (Some(b), Some(o)) => Some(McpOAuthPatch {
            issuer_url: o.issuer_url.clone().or_else(|| b.issuer_url.clone()),
            client_id: o.client_id.clone().or_else(|| b.client_id.clone()),
            client_secret_env: o
                .client_secret_env
                .clone()
                .or_else(|| b.client_secret_env.clone()),
            allow_private_addresses: o.allow_private_addresses.or(b.allow_private_addresses),
            scopes: o.scopes.clone().or_else(|| b.scopes.clone()),
        }),
    };
    McpServerPatch {
        url: overlay.url.clone().or_else(|| base.url.clone()),
        enabled_by_default: overlay.enabled_by_default.or(base.enabled_by_default),
        read_only: overlay.read_only.or(base.read_only),
        allowed_tools: overlay
            .allowed_tools
            .clone()
            .or_else(|| base.allowed_tools.clone()),
        denied_tools: overlay
            .denied_tools
            .clone()
            .or_else(|| base.denied_tools.clone()),
        oauth,
    }
}

pub(super) fn finalize_mcp_server(name: &str, patch: &McpServerPatch) -> McpServerConfig {
    let oauth = patch.oauth.as_ref().map(|o| McpOAuthConfig {
        issuer_url: o.issuer_url.clone().unwrap_or_default(),
        client_id: o.client_id.clone(),
        client_secret_env: o.client_secret_env.clone(),
        allow_private_addresses: o.allow_private_addresses.unwrap_or(false),
        scopes: o.scopes.clone().unwrap_or_default(),
    });
    McpServerConfig {
        name: name.to_owned(),
        url: patch.url.as_deref().unwrap_or_default().trim().to_owned(),
        enabled_by_default: patch.enabled_by_default.unwrap_or(false),
        read_only: patch.read_only.unwrap_or(false),
        allowed_tools: patch.allowed_tools.clone(),
        denied_tools: patch.denied_tools.clone(),
        oauth,
    }
}

impl Config {
    pub(super) fn resolved_mcp_patches(
        &self,
        profile: Option<&ProfileConfig>,
    ) -> BTreeMap<String, McpServerPatch> {
        let mut merged = self.mcp.servers.clone();
        if let Some(p) = profile {
            for (name, patch) in &p.mcp.servers {
                merged
                    .entry(name.clone())
                    .and_modify(|existing| *existing = merge_mcp_patch(existing, patch))
                    .or_insert_with(|| patch.clone());
            }
        }
        let allowed = profile
            .and_then(|p| p.mcp.allowed.as_ref())
            .or(self.mcp.allowed.as_ref());
        if let Some(allow) = allowed {
            merged.retain(|name, _| allow.iter().any(|a| a == name));
        }
        let disabled = profile
            .and_then(|p| p.mcp.disabled.as_ref())
            .or(self.mcp.disabled.as_ref());
        if let Some(deny) = disabled {
            merged.retain(|name, _| !deny.iter().any(|d| d == name));
        }
        merged
    }

    fn resolve_mcp_servers(&self, profile: Option<&ProfileConfig>) -> Vec<McpServerConfig> {
        self.resolved_mcp_patches(profile)
            .iter()
            .map(|(name, patch)| finalize_mcp_server(name, patch))
            .collect()
    }

    pub fn all_configured_mcp(&self) -> Vec<McpServerConfig> {
        let mut all = Vec::new();
        if self.profiles.is_empty() {
            all.extend(self.resolve_mcp_servers(None));
        } else {
            for profile in self.profiles.values() {
                for server in self.resolve_mcp_servers(Some(profile)) {
                    if !all.contains(&server) {
                        all.push(server);
                    }
                }
            }
        }
        all
    }

    pub fn accessible_mcp_servers(&self, user: &UserContext, name: &str) -> Vec<McpServerConfig> {
        let mut out = Vec::new();
        for summary in self.accessible_profiles(user) {
            let profile = (!self.profiles.is_empty())
                .then(|| self.profiles.get(&summary.id))
                .flatten();
            for server in self.resolve_mcp_servers(profile) {
                if server.name == name && !out.contains(&server) {
                    out.push(server);
                }
            }
        }
        out
    }

    pub fn auto_discover_endpoints(&self) -> Vec<LlmEndpoint> {
        let mut out = Vec::new();
        let mut collect = |profile: Option<&ProfileConfig>| {
            let auto = profile
                .and_then(|p| p.llm.auto_discover_models)
                .or(self.llm.auto_discover_models)
                .unwrap_or(false);
            if !auto {
                return;
            }
            let Some(base_url) = profile
                .and_then(|p| p.llm.base_url.as_deref())
                .or(self.llm.base_url.as_deref())
                .map(|u| u.trim().trim_end_matches('/').to_owned())
                .filter(|u| !u.is_empty())
            else {
                return;
            };
            let ep = LlmEndpoint {
                base_url,
                api_key_env: resolve_api_key_env(&self.llm, profile.map(|p| &p.llm)),
            };
            if !out.contains(&ep) {
                out.push(ep);
            }
        };

        if self.profiles.is_empty() {
            collect(None);
        } else {
            for profile in self.profiles.values() {
                collect(Some(profile));
            }
        }
        out
    }

    pub fn accessible_profiles(&self, user: &UserContext) -> Vec<ProfileSummary> {
        if self.profiles.is_empty() {
            return vec![ProfileSummary {
                id: DEFAULT_PROFILE_ID.to_owned(),
                name: "Default".to_owned(),
                default: true,
                temporary_only: self.temporary_only.unwrap_or(false),
            }];
        }

        let any_explicit_default = self.profiles.values().any(|p| p.default);
        let mut list: Vec<ProfileSummary> = self
            .profiles
            .iter()
            .filter(|(_, p)| p.is_accessible(self.auth.enabled, &user.groups))
            .map(|(id, p)| ProfileSummary {
                id: id.clone(),
                name: clean_opt(p.name.as_deref()).unwrap_or(id).to_owned(),
                default: p.default || (!any_explicit_default && id == DEFAULT_PROFILE_ID),
                temporary_only: p.temporary_only.or(self.temporary_only).unwrap_or(false),
            })
            .collect();

        list.sort_by(|a, b| b.default.cmp(&a.default).then_with(|| a.id.cmp(&b.id)));
        list
    }

    pub fn resolve_profile_id(
        &self,
        user: &UserContext,
        requested: Option<&str>,
        fallback: Option<&str>,
        strict: bool,
    ) -> Result<String, AppError> {
        let accessible = self.accessible_profiles(user);
        if accessible.is_empty() {
            return Err(AppError::Forbidden(
                "no profile is assigned to your account".to_owned(),
            ));
        }

        if let Some(req) = clean_opt(requested) {
            if accessible.iter().any(|p| p.id == req) {
                return Ok(req.to_owned());
            }
            if strict {
                return Err(AppError::Forbidden(format!(
                    "profile '{req}' is not accessible"
                )));
            }
        }

        if let Some(fb) = clean_opt(fallback)
            && accessible.iter().any(|p| p.id == fb)
        {
            return Ok(fb.to_owned());
        }

        Ok(accessible[0].id.clone())
    }

    pub fn effective_for_profile(
        &self,
        profile_id: &str,
        discovered: &HashMap<LlmEndpoint, Vec<String>>,
    ) -> EffectiveConfig {
        let profile = (!self.profiles.is_empty())
            .then(|| self.profiles.get(profile_id))
            .flatten();
        let any_explicit_default = self.profiles.values().any(|p| p.default);
        let is_default_profile = match profile {
            None => true,
            Some(p) => p.default || (!any_explicit_default && profile_id == DEFAULT_PROFILE_ID),
        };
        let profile_name = match profile {
            None => "Default".to_owned(),
            Some(p) => clean_opt(p.name.as_deref())
                .unwrap_or(profile_id)
                .to_owned(),
        };

        let temporary_only = profile
            .and_then(|p| p.temporary_only)
            .or(self.temporary_only)
            .unwrap_or(false);
        let max_file_size = profile
            .and_then(|p| p.files.max_file_size)
            .or(self.files.max_file_size)
            .unwrap_or_else(default_max_file_size);

        let llm_base_url = profile
            .and_then(|p| p.llm.base_url.as_deref())
            .or(self.llm.base_url.as_deref())
            .unwrap_or_default()
            .trim()
            .to_owned();
        let llm_api_key_env = resolve_api_key_env(&self.llm, profile.map(|p| &p.llm));
        let max_m_tokens = profile
            .and_then(|p| p.llm.max_m_tokens)
            .or(self.llm.max_m_tokens)
            .filter(|&m| m > 0.0);
        let max_tool_rounds = profile
            .and_then(|p| p.llm.max_tool_rounds)
            .or(self.llm.max_tool_rounds)
            .filter(|&n| n > 0);
        let default_model = clean_opt(
            profile
                .and_then(|p| p.llm.default_model.as_deref())
                .or(self.llm.default_model.as_deref()),
        )
        .map(str::to_owned);
        let auto_discover = profile
            .and_then(|p| p.llm.auto_discover_models)
            .or(self.llm.auto_discover_models)
            .unwrap_or(false);
        let reasoning_tags = profile
            .and_then(|p| p.llm.reasoning_tags.clone())
            .or_else(|| self.llm.reasoning_tags.clone())
            .unwrap_or_default();
        let mut models = profile
            .and_then(|p| p.llm.models.clone())
            .or_else(|| self.llm.models.clone())
            .unwrap_or_default();

        if auto_discover {
            let endpoint = LlmEndpoint {
                base_url: llm_base_url.trim_end_matches('/').to_owned(),
                api_key_env: llm_api_key_env.clone(),
            };
            if let Some(ids) = discovered.get(&endpoint) {
                for id in ids {
                    if !models.iter().any(|m| m.id == *id) {
                        models.push(ModelConfig {
                            id: id.clone(),
                            name: None,
                            system_prompt: None,
                            reasoning_tags: reasoning_tags.clone(),
                            default_reasoning: None,
                            tags: ModelTags::default(),
                        });
                    }
                }
            }
        }

        if let Some(allow) = profile
            .and_then(|p| p.llm.allowed_models.as_ref())
            .or(self.llm.allowed_models.as_ref())
        {
            models.retain(|m| allow.iter().any(|id| id == &m.id));
        }
        if let Some(deny) = profile
            .and_then(|p| p.llm.disabled_models.as_ref())
            .or(self.llm.disabled_models.as_ref())
        {
            models.retain(|m| !deny.iter().any(|id| id == &m.id));
        }

        let prompts = PromptsConfig {
            developer_preprompt: profile
                .and_then(|p| p.prompts.developer_preprompt.clone())
                .or_else(|| self.prompts.developer_preprompt.clone()),
            system_prompt: profile
                .and_then(|p| p.prompts.system_prompt.clone())
                .or_else(|| self.prompts.system_prompt.clone()),
        };

        let defaults = ToolDefaults::default();
        let tools = ToolDefaults {
            current_timestamp: profile
                .and_then(|p| p.tools.current_timestamp)
                .or(self.tools.current_timestamp)
                .unwrap_or(defaults.current_timestamp),
            shared: profile
                .and_then(|p| p.tools.shared)
                .or(self.tools.shared)
                .unwrap_or(defaults.shared),
            ask_user: profile
                .and_then(|p| p.tools.ask_user)
                .or(self.tools.ask_user)
                .unwrap_or(defaults.ask_user),
            search: profile
                .and_then(|p| p.tools.search)
                .or(self.tools.search)
                .unwrap_or(defaults.search),
            current_location: profile
                .and_then(|p| p.tools.current_location)
                .or(self.tools.current_location)
                .unwrap_or(defaults.current_location),
        };

        let tools_allowed = profile
            .and_then(|p| p.tools.allowed.as_deref())
            .or(self.tools.allowed.as_deref());
        let tools_disabled = profile
            .and_then(|p| p.tools.disabled.as_deref())
            .or(self.tools.disabled.as_deref());
        let allowed_tools = BuiltinTool::ALL
            .into_iter()
            .filter(|tool| tools_allowed.is_none_or(|allow| allow.contains(tool)))
            .filter(|tool| tools_disabled.is_none_or(|deny| !deny.contains(tool)))
            .collect();

        let mcp = self.resolve_mcp_servers(profile);

        EffectiveConfig {
            profile_id: if self.profiles.is_empty() {
                DEFAULT_PROFILE_ID.to_owned()
            } else {
                profile_id.to_owned()
            },
            profile_name,
            is_default_profile,
            temporary_only,
            max_file_size,
            llm_base_url,
            llm_api_key_env,
            max_m_tokens,
            max_tool_rounds,
            default_model,
            reasoning_tags,
            models,
            mcp,
            prompts,
            tools,
            allowed_tools,
        }
    }

    pub fn effective_for(
        &self,
        user: &UserContext,
        requested: Option<&str>,
        fallback: Option<&str>,
        strict: bool,
        discovered: &HashMap<LlmEndpoint, Vec<String>>,
    ) -> Result<EffectiveConfig, AppError> {
        let id = self.resolve_profile_id(user, requested, fallback, strict)?;
        Ok(self.effective_for_profile(&id, discovered))
    }
}
