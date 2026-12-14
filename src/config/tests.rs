use super::{
    BrandingConfig, Config, LlmEndpoint,
    schema::{default_max_file_size, glob_match},
};
use crate::domain::{BuiltinTool, UserContext};
use rmcp::model::{Tool, ToolAnnotations};
use std::{collections::HashMap, sync::Arc};

#[test]
fn example_config_parses_cleanly() {
    let raw = include_str!("../../config.example.toml");
    let cfg = Config::parse_toml(raw).expect("config.example.toml must stay valid");
    assert!(cfg.profiles.is_empty());
    let eff = cfg
        .effective_for(&UserContext::local(), None, None, false, &HashMap::new())
        .expect("default profile");
    assert_eq!(eff.profile_id, "default");
    assert_eq!(eff.mcp.len(), 2);
}

#[test]
fn branding_colors_default_and_reject_invalid_hex() {
    let branding: BrandingConfig = toml::from_str("").expect("default branding");
    assert_eq!(branding.safe_accent(), "#4f8cff");
    assert_eq!(branding.safe_background(), "#0d0f12");
    assert_eq!(branding.safe_panel(), "#13161b");

    let branding: BrandingConfig = toml::from_str(
        "accent_color = '#red'\nbackground_color = ' #ABC '\npanel_color = '#123; color: red'",
    )
    .expect("custom branding");
    assert_eq!(branding.safe_accent(), "#4f8cff");
    assert_eq!(branding.safe_background(), "#ABC");
    assert_eq!(branding.safe_panel(), "#13161b");
}

#[test]
fn global_is_optional_when_profiles_supply_llm() {
    let cfg = Config::parse_toml(
        r#"
[profiles.it]
name = "IT"
[profiles.it.llm]
base_url = "https://it-llm.example/v1"
api_key_env = "SUN_IT_KEY"
[[profiles.it.llm.models]]
id = "it-model"

[profiles.local]
name = "Local Ollama"
[profiles.local.llm]
base_url = "http://127.0.0.1:11434/v1"
api_key_env = ""
[[profiles.local.llm.models]]
id = "llama3"
"#,
    )
    .expect("profiles without global llm");

    let user = UserContext::local();
    let accessible = cfg.accessible_profiles(&user);
    assert_eq!(
        accessible.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
        vec!["it", "local"]
    );

    let it = cfg
        .effective_for(&user, Some("it"), None, true, &HashMap::new())
        .expect("it");
    assert_eq!(it.llm_base_url, "https://it-llm.example/v1");
    assert_eq!(it.llm_api_key_env.as_deref(), Some("SUN_IT_KEY"));
    assert_eq!(it.max_file_size, default_max_file_size());

    let local = cfg
        .effective_for(&user, Some("local"), None, true, &HashMap::new())
        .expect("local");
    assert_eq!(local.llm_base_url, "http://127.0.0.1:11434/v1");
    assert_eq!(local.llm_api_key_env, None);

    // Missing llm.base_url everywhere is rejected.
    assert!(Config::parse_toml("[profiles.empty]\nname = \"Broken\"\n").is_err());
    assert!(Config::parse_toml("").is_err());
}

#[test]
fn profile_access_and_ordering_cover_local_and_oidc_groups() {
    let raw = r#"
[auth]
enabled = true
issuer_url = "https://idp.example.com"
client_id = "sun"
redirect_url = "https://sun.example.com/auth/callback"

[llm]
base_url = "https://llm.example/v1"

[profiles.finance]
groups = ["finance"]

[profiles.it]
groups = ["it", "sre"]
default = true

[profiles.private]
name = "Private (ZDR)"

[profiles.locked]
groups = []
"#;
    let mut cfg = Config::parse_toml(raw).expect("valid config");

    let sre = UserContext {
        user_id: "alice".to_owned(),
        groups: vec!["sre".to_owned()],
    };
    let sre_profiles: Vec<_> = cfg
        .accessible_profiles(&sre)
        .into_iter()
        .map(|p| p.id)
        .collect();
    // default = true comes first, then alphabetical; `locked` (groups = []) matches nobody.
    assert_eq!(sre_profiles, vec!["it", "private"]);

    // User with no matching group still gets public profile (omitted `groups`).
    let guest = UserContext {
        user_id: "guest".to_owned(),
        groups: vec!["intern".to_owned()],
    };
    assert_eq!(
        cfg.accessible_profiles(&guest)
            .into_iter()
            .map(|p| p.id)
            .collect::<Vec<_>>(),
        vec!["private"]
    );

    // Strict request for unauthorized profile fails with Forbidden.
    assert!(
        cfg.effective_for(&guest, Some("finance"), None, true, &HashMap::new())
            .is_err()
    );

    // When auth is disabled, group-restricted profiles are unavailable; public profiles remain accessible.
    cfg.auth.enabled = false;
    assert_eq!(
        cfg.accessible_profiles(&UserContext::local())
            .into_iter()
            .map(|p| p.id)
            .collect::<Vec<_>>(),
        vec!["private"]
    );
}

#[test]
fn rejects_secrets_invalid_env_names_and_non_http_mcp_in_config_toml() {
    for raw in [
        "[llm]\nbase_url = \"https://api.openai.com/v1\"\napi_key = \"sk-secret\"\n",
        "[llm]\nbase_url = \"https://api.openai.com/v1\"\napi_key_env = \"sk-live-123\"\n",
        "[auth]\nenabled = true\nclient_secret = \"sec\"\n[llm]\nbase_url = \"https://api.openai.com/v1\"\n",
        "[llm]\nbase_url = \"https://api.openai.com/v1\"\n[mcp.servers.ops]\nurl = \"https://mcp.example.com\"\ntoken = \"sec\"\n",
        "[llm]\nbase_url = \"https://api.openai.com/v1\"\n[mcp.servers.ops]\nurl = \"stdio:///usr/bin/mcp\"\n",
        "[llm]\nbase_url = \"https://api.openai.com/v1\"\n[mcp.servers.ops]\ncommand = \"npx\"\nurl = \"https://mcp.example.com\"\n",
        "[llm]\nbase_url = \"https://api.openai.com/v1\"\n[mcp.servers.ops]\ntransport = \"sse\"\nurl = \"https://mcp.example.com\"\n",
        // Multiple default = true profiles.
        "[llm]\nbase_url = \"https://llm.example/v1\"\n[profiles.a]\ndefault = true\n[profiles.b]\ndefault = true\n",
        // Patched MCP server with typo (missing url globally and in profile).
        "[llm]\nbase_url = \"https://llm.example/v1\"\n[profiles.a.mcp.servers.typo]\nread_only = true\n",
        // Legacy [groups.*] is rejected cleanly.
        "[llm]\nbase_url = \"https://llm.example/v1\"\n[groups.team]\nmax_file_size = 100\n",
    ] {
        assert!(
            Config::parse_toml(raw).is_err(),
            "expected error for:\n{raw}"
        );
    }
}

#[test]
fn mcp_oauth_requires_oidc_and_secure_urls() {
    let raw = r#"
[auth]
enabled = true
issuer_url = "https://idp.example.com"
client_id = "sun"
redirect_url = "https://sun.example.com/auth/callback"
[llm]
base_url = "https://llm.example.com/v1"
[mcp.servers.ops]
url = "https://mcp.example.com/mcp"
[mcp.servers.ops.oauth]
issuer_url = "https://oauth.example.com"
client_id = "sun-mcp"
"#;
    assert!(Config::parse_toml(raw).is_ok());
    let cimd = raw.replace("client_id = \"sun-mcp\"", "");
    let cfg = Config::parse_toml(&cimd).expect("HTTPS Sun can publish client metadata");
    let servers = cfg.all_configured_mcp();
    assert!(
        servers[0]
            .oauth
            .as_ref()
            .expect("OAuth")
            .client_id
            .is_none()
    );
    assert!(
        Config::parse_toml(&cimd.replace("https://sun.example.com", "http://localhost")).is_err()
    );
    for (old, new) in [
        ("enabled = true", "enabled = false"),
        ("https://mcp.example.com", "http://mcp.example.com"),
        ("https://oauth.example.com", "http://oauth.example.com"),
        (
            "client_id = \"sun-mcp\"",
            "client_id = \"sun-mcp\"\nclient_secret = \"secret\"",
        ),
        ("client_id = \"sun-mcp\"", "client_id = \"   \""),
    ] {
        assert!(
            Config::parse_toml(&raw.replace(old, new)).is_err(),
            "expected error replacing {old} with {new}"
        );
    }
}

#[test]
fn profile_overlays_models_prompts_tools_mcp_and_discovery_endpoints() {
    let raw = r#"
[auth]
enabled = true
issuer_url = "https://idp.example.com"
client_id = "sun"
redirect_url = "https://sun.example.com/auth/callback"

[prompts]
developer_preprompt = "DEV_RULE"
system_prompt = "GLOBAL_PROMPT"

[llm]
base_url = "https://api.openai.com/v1"
auto_discover_models = true
max_m_tokens = 2.5
max_tool_rounds = 5

[[llm.models]]
id = "m1"

[[llm.models]]
id = "m2"
system_prompt = "MODEL_PROMPT"

[mcp.servers.web-search]
url = "https://mcp.example.com/search"
enabled_by_default = true

[mcp.servers.infra]
url = "https://mcp.example.com/infra"
[mcp.servers.infra.oauth]
issuer_url = "https://oauth.example.com"
client_id = "sun-mcp"
scopes = ["tools:read"]

[profiles.default]
default = true

[profiles.private]
name = "Private (ZDR)"
temporary_only = true
[profiles.private.llm]
api_key_env = "SUN_ZDR_API_KEY"
disabled_models = ["m1"]
max_tool_rounds = 0
[profiles.private.tools]
disabled = ["current_location", "search"]
[profiles.private.mcp]
disabled = ["web-search"]

[profiles.sre]
groups = ["sre"]
[profiles.sre.llm]
max_m_tokens = 50.0
allowed_models = ["m2"]
[profiles.sre.tools]
search = true
[profiles.sre.mcp]
allowed = ["infra"]
[profiles.sre.mcp.servers.infra]
read_only = true
allowed_tools = ["get_*", "list_*"]
[profiles.sre.mcp.servers.infra.oauth]
scopes = ["tools:read", "tools:audit"]
"#;
    let cfg = Config::parse_toml(raw).expect("valid config");
    let endpoints = cfg.auto_discover_endpoints();
    assert_eq!(endpoints.len(), 2);

    let mut discovered = HashMap::new();
    discovered.insert(
        LlmEndpoint {
            base_url: "https://api.openai.com/v1".to_owned(),
            api_key_env: Some("SUN_LLM_API_KEY".to_owned()),
        },
        vec!["std-discovered".to_owned()],
    );
    discovered.insert(
        LlmEndpoint {
            base_url: "https://api.openai.com/v1".to_owned(),
            api_key_env: Some("SUN_ZDR_API_KEY".to_owned()),
        },
        vec!["zdr-discovered".to_owned()],
    );

    let user = UserContext {
        user_id: "u_1".to_owned(),
        groups: vec!["sre".to_owned()],
    };

    let eff_default = cfg
        .effective_for(&user, Some("default"), None, true, &discovered)
        .expect("default");
    assert_eq!(eff_default.max_tokens_limit(), Some(2_500_000));
    assert_eq!(eff_default.max_tool_rounds, Some(5));
    assert_eq!(
        eff_default
            .models
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        vec!["m1", "m2", "std-discovered"]
    );
    assert_eq!(eff_default.mcp.len(), 2);
    assert_eq!(
        eff_default.resolve_system_prompt("m1", None).as_deref(),
        Some("DEV_RULE\n\nGLOBAL_PROMPT")
    );

    let eff_priv = cfg
        .effective_for(&user, Some("private"), None, true, &discovered)
        .expect("private");
    assert!(eff_priv.temporary_only);
    assert_eq!(eff_priv.llm_api_key_env.as_deref(), Some("SUN_ZDR_API_KEY"));
    assert_eq!(eff_priv.max_tool_rounds, None);
    assert_eq!(
        eff_priv
            .models
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        vec!["m2", "zdr-discovered"]
    );
    assert!(!eff_priv.allows_tool(BuiltinTool::CurrentLocation));
    assert!(!eff_priv.allows_tool(BuiltinTool::Search));
    assert!(eff_priv.allows_tool(BuiltinTool::CurrentTimestamp));
    assert_eq!(
        eff_priv
            .mcp
            .iter()
            .map(|s| s.name.as_str())
            .collect::<Vec<_>>(),
        vec!["infra"]
    );

    let eff_sre = cfg
        .effective_for(&user, Some("sre"), None, true, &discovered)
        .expect("sre");
    assert_eq!(eff_sre.max_tokens_limit(), Some(50_000_000));
    assert_eq!(eff_sre.models.len(), 1);
    assert_eq!(eff_sre.models[0].id, "m2");
    assert!(eff_sre.tools.search);
    assert_eq!(eff_sre.mcp.len(), 1);
    let infra = &eff_sre.mcp[0];
    assert_eq!(infra.name, "infra");
    assert!(infra.read_only);
    assert_eq!(
        infra.oauth.as_ref().expect("oauth").scopes,
        vec!["tools:read", "tools:audit"]
    );
    assert_eq!(
        infra.oauth.as_ref().expect("oauth").client_id.as_deref(),
        Some("sun-mcp")
    );
    assert_eq!(
        eff_sre
            .resolve_system_prompt("m2", Some("CHAT_PROMPT"))
            .as_deref(),
        Some("DEV_RULE\n\nMODEL_PROMPT\n\nCHAT_PROMPT")
    );

    let make_tool = |name: &str, ro: Option<bool>| {
        let mut t = Tool::new(name.to_owned(), "", Arc::new(serde_json::Map::new()));
        if let Some(flag) = ro {
            t.annotations = Some(ToolAnnotations::new().read_only(flag));
        }
        t
    };
    assert!(infra.allows_tool(&make_tool("get_pods", Some(true))));
    assert!(!infra.allows_tool(&make_tool("get_pods", Some(false))));
    assert!(!infra.allows_tool(&make_tool("get_pods", None)));
    assert!(!infra.allows_tool(&make_tool("delete_pod", Some(true))));
}

#[test]
fn glob_match_handles_wildcards_and_exact_patterns() {
    assert!(glob_match("*", "anything"));
    assert!(glob_match("get_*", "get_pods"));
    assert!(!glob_match("get_*", "set_pods"));
    assert!(glob_match("*_read", "db_read"));
    assert!(!glob_match("*_read", "db_write"));
    assert!(glob_match("a*b*c", "axxxbbyyyc"));
    assert!(glob_match("exact", "exact"));
    assert!(!glob_match("exact", "exact2"));
}
