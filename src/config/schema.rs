use super::clean_opt;
use crate::domain::BuiltinTool;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fmt, path::PathBuf};

pub const DEFAULT_LLM_API_KEY_ENV: &str = "SUN_LLM_API_KEY";
pub const DEFAULT_PROFILE_ID: &str = "default";

#[derive(Clone, Default)]
pub struct Secrets {
    pub llm_api_key: Option<String>,
    pub oidc_client_secret: Option<String>,
    pub extra_env: BTreeMap<String, String>,
}

impl fmt::Debug for Secrets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mask = |v: &Option<String>| v.as_ref().map(|_| "[REDACTED]");
        let extra_keys: Vec<&str> = self.extra_env.keys().map(String::as_str).collect();
        f.debug_struct("Secrets")
            .field("llm_api_key", &mask(&self.llm_api_key))
            .field("oidc_client_secret", &mask(&self.oidc_client_secret))
            .field("extra_env_keys", &extra_keys)
            .finish()
    }
}

fn read_env_secret(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
}

impl Secrets {
    pub fn from_env() -> Self {
        Self {
            llm_api_key: read_env_secret(DEFAULT_LLM_API_KEY_ENV),
            oidc_client_secret: read_env_secret("SUN_OIDC_CLIENT_SECRET"),
            extra_env: BTreeMap::new(),
        }
    }

    pub fn resolve_llm_api_key(&self, env_name: Option<&str>) -> Option<String> {
        let name = env_name?;
        if name == DEFAULT_LLM_API_KEY_ENV {
            return self.llm_api_key.clone();
        }
        self.extra_env
            .get(name)
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
            .or_else(|| read_env_secret(name))
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub server: ServerConfig,
    #[serde(default)]
    pub branding: BrandingConfig,
    #[serde(default)]
    pub auth: AuthConfig,
    #[serde(default)]
    pub temporary_only: Option<bool>,
    #[serde(default)]
    pub files: FilesConfig,
    #[serde(default)]
    pub prompts: PromptsConfig,
    #[serde(default)]
    pub llm: LlmConfig,
    #[serde(default)]
    pub tools: ToolsConfig,
    #[serde(default)]
    pub mcp: McpConfig,
    #[serde(default)]
    pub profiles: BTreeMap<String, ProfileConfig>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerConfig {
    #[serde(default = "default_bind")]
    pub bind: String,
    #[serde(default = "default_data_dir")]
    pub data_dir: PathBuf,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            bind: default_bind(),
            data_dir: default_data_dir(),
        }
    }
}

const DEFAULT_ACCENT_COLOR: &str = "#4f8cff";
const DEFAULT_BACKGROUND_COLOR: &str = "#0d0f12";
const DEFAULT_PANEL_COLOR: &str = "#13161b";
const DEFAULT_FONT_FAMILY: &str = "Palatino, 'Palatino Linotype', 'Book Antiqua', Georgia, serif";

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BrandingConfig {
    pub name: String,
    pub logo: Option<String>,
    pub accent_color: String,
    pub background_color: String,
    pub panel_color: String,
    pub font_family: String,
    pub welcome_message: String,
    pub show_version: bool,
}

impl Default for BrandingConfig {
    fn default() -> Self {
        Self {
            name: "sun".to_owned(),
            logo: None,
            accent_color: DEFAULT_ACCENT_COLOR.to_owned(),
            background_color: DEFAULT_BACKGROUND_COLOR.to_owned(),
            panel_color: DEFAULT_PANEL_COLOR.to_owned(),
            font_family: DEFAULT_FONT_FAMILY.to_owned(),
            welcome_message: "Embrace the sun".to_owned(),
            show_version: false,
        }
    }
}

impl BrandingConfig {
    pub fn safe_accent(&self) -> &str {
        safe_color(&self.accent_color, DEFAULT_ACCENT_COLOR)
    }

    pub fn safe_background(&self) -> &str {
        safe_color(&self.background_color, DEFAULT_BACKGROUND_COLOR)
    }

    pub fn safe_panel(&self) -> &str {
        safe_color(&self.panel_color, DEFAULT_PANEL_COLOR)
    }

    pub fn safe_font_family(&self) -> &str {
        let font = self.font_family.trim();
        if !font.is_empty()
            && font
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b" ,-'\"".contains(&b))
        {
            font
        } else {
            DEFAULT_FONT_FAMILY
        }
    }
}

fn safe_color<'a>(color: &'a str, fallback: &'static str) -> &'a str {
    let color = color.trim();
    let valid = color
        .strip_prefix('#')
        .is_some_and(|h| matches!(h.len(), 3 | 6) && h.bytes().all(|b| b.is_ascii_hexdigit()));
    if valid { color } else { fallback }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub issuer_url: Option<String>,
    #[serde(default)]
    pub client_id: Option<String>,
    #[serde(default)]
    pub redirect_url: Option<String>,
    #[serde(default = "default_scopes")]
    pub scopes: Vec<String>,
    #[serde(default = "default_groups_claim")]
    pub groups_claim: String,
    #[serde(default = "default_session_ttl")]
    pub session_ttl_seconds: u64,
}

impl Default for AuthConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            issuer_url: None,
            client_id: None,
            redirect_url: None,
            scopes: default_scopes(),
            groups_claim: default_groups_claim(),
            session_ttl_seconds: default_session_ttl(),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FilesConfig {
    #[serde(default)]
    pub max_file_size: Option<u64>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PromptsConfig {
    #[serde(default)]
    pub developer_preprompt: Option<String>,
    #[serde(default)]
    pub system_prompt: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LlmConfig {
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub api_key_env: Option<String>,
    #[serde(default)]
    pub auto_discover_models: Option<bool>,
    #[serde(default)]
    pub default_model: Option<String>,
    #[serde(default)]
    pub reasoning_tags: Option<Vec<String>>,
    #[serde(default)]
    pub max_m_tokens: Option<f64>,
    #[serde(default)]
    pub max_tool_rounds: Option<u32>,
    #[serde(default)]
    pub models: Option<Vec<ModelConfig>>,
    #[serde(default)]
    pub allowed_models: Option<Vec<String>>,
    #[serde(default)]
    pub disabled_models: Option<Vec<String>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelConfig {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub system_prompt: Option<String>,
    #[serde(default)]
    pub reasoning_tags: Vec<String>,
    #[serde(default)]
    pub default_reasoning: Option<String>,
    #[serde(default)]
    pub tags: ModelTags,
}

impl ModelConfig {
    pub fn display_name(&self) -> &str {
        clean_opt(self.name.as_deref()).unwrap_or(&self.id)
    }

    pub fn effective_reasoning_tags<'a>(&'a self, fallback: &'a [String]) -> &'a [String] {
        if self.reasoning_tags.is_empty() {
            fallback
        } else {
            &self.reasoning_tags
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelTags {
    #[serde(default)]
    pub smartness: Option<String>,
    #[serde(default)]
    pub pace: Option<String>,
    #[serde(default)]
    pub price: Option<String>,
    #[serde(default)]
    pub extra: BTreeMap<String, String>,
}

impl ModelTags {
    pub fn badge_list(&self) -> Vec<(&str, &str)> {
        let mut out = Vec::new();
        for (k, v) in [
            ("smartness", self.smartness.as_deref()),
            ("pace", self.pace.as_deref()),
            ("price", self.price.as_deref()),
        ] {
            if let Some(val) = clean_opt(v) {
                out.push((k, val));
            }
        }
        for (k, v) in &self.extra {
            if let Some(val) = clean_opt(Some(v)) {
                out.push((k.as_str(), val));
            }
        }
        out
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolsConfig {
    #[serde(default)]
    pub allowed: Option<Vec<BuiltinTool>>,
    #[serde(default)]
    pub disabled: Option<Vec<BuiltinTool>>,
    #[serde(default)]
    pub current_timestamp: Option<bool>,
    #[serde(default)]
    pub shared: Option<bool>,
    #[serde(default)]
    pub ask_user: Option<bool>,
    #[serde(default)]
    pub search: Option<bool>,
    #[serde(default)]
    pub current_location: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpConfig {
    #[serde(default)]
    pub allowed: Option<Vec<String>>,
    #[serde(default)]
    pub disabled: Option<Vec<String>>,
    #[serde(default)]
    pub servers: BTreeMap<String, McpServerPatch>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpServerPatch {
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub enabled_by_default: Option<bool>,
    #[serde(default)]
    pub read_only: Option<bool>,
    #[serde(default)]
    pub allowed_tools: Option<Vec<String>>,
    #[serde(default)]
    pub denied_tools: Option<Vec<String>>,
    #[serde(default)]
    pub oauth: Option<McpOAuthPatch>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpOAuthPatch {
    #[serde(default)]
    pub issuer_url: Option<String>,
    #[serde(default)]
    pub client_id: Option<String>,
    #[serde(default)]
    pub client_secret_env: Option<String>,
    #[serde(default)]
    pub allow_private_addresses: Option<bool>,
    #[serde(default)]
    pub scopes: Option<Vec<String>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpServerConfig {
    pub name: String,
    pub url: String,
    pub enabled_by_default: bool,
    pub read_only: bool,
    pub allowed_tools: Option<Vec<String>>,
    pub denied_tools: Option<Vec<String>>,
    pub oauth: Option<McpOAuthConfig>,
}

impl McpServerConfig {
    pub fn allows_tool(&self, tool: &rmcp::model::Tool) -> bool {
        if self.read_only && tool.annotations.as_ref().and_then(|a| a.read_only_hint) != Some(true)
        {
            return false;
        }
        let name = tool.name.as_ref();
        if let Some(allowed) = &self.allowed_tools
            && !allowed.iter().any(|pat| glob_match(pat, name))
        {
            return false;
        }
        if let Some(denied) = &self.denied_tools
            && denied.iter().any(|pat| glob_match(pat, name))
        {
            return false;
        }
        true
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct McpOAuthConfig {
    pub issuer_url: String,
    pub client_id: Option<String>,
    pub client_secret_env: Option<String>,
    pub allow_private_addresses: bool,
    pub scopes: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileConfig {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub default: bool,
    #[serde(default)]
    pub groups: Option<Vec<String>>,
    #[serde(default)]
    pub temporary_only: Option<bool>,
    #[serde(default)]
    pub files: FilesConfig,
    #[serde(default)]
    pub prompts: PromptsConfig,
    #[serde(default)]
    pub llm: LlmConfig,
    #[serde(default)]
    pub tools: ToolsConfig,
    #[serde(default)]
    pub mcp: McpConfig,
}

impl ProfileConfig {
    pub fn is_accessible(&self, auth_enabled: bool, user_groups: &[String]) -> bool {
        match &self.groups {
            None => true,
            Some(allowed) => auth_enabled && user_groups.iter().any(|g| allowed.contains(g)),
        }
    }
}

pub fn glob_match(pattern: &str, text: &str) -> bool {
    let (p, t) = (pattern.as_bytes(), text.as_bytes());
    let (mut pi, mut ti) = (0, 0);
    let (mut star_pi, mut star_ti) = (None, 0);
    while ti < t.len() {
        if pi < p.len() && p[pi] == t[ti] {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == b'*' {
            star_pi = Some(pi);
            star_ti = ti;
            pi += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

fn default_bind() -> String {
    "0.0.0.0:3030".to_owned()
}
fn default_data_dir() -> PathBuf {
    PathBuf::from("data")
}
pub(super) fn default_max_file_size() -> u64 {
    26_214_400
}
fn default_scopes() -> Vec<String> {
    vec![
        "openid".to_owned(),
        "profile".to_owned(),
        "email".to_owned(),
    ]
}
fn default_groups_claim() -> String {
    "groups".to_owned()
}
fn default_session_ttl() -> u64 {
    28_800
}
