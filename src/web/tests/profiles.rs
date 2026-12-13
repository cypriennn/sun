use super::*;
use crate::{
    config::{Config, Secrets},
    storage::new_id,
};
use axum::{
    Json,
    extract::State as AxumState,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::IntoResponse,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tokio::net::TcpListener;

async fn serve(app: Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    (
        base,
        tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") }),
    )
}

fn events(body: &str) -> Vec<Value> {
    body.lines()
        .map(|l| serde_json::from_str(l).expect("NDJSON"))
        .collect()
}

type RecordedCalls = Arc<Mutex<Vec<(String, Value)>>>;

#[tokio::test]
async fn profiles_switch_api_keys_discovery_temporary_only_and_search_isolation() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let seen: RecordedCalls = Arc::new(Mutex::new(Vec::new()));
    let seen_clone = Arc::clone(&seen);

    let upstream = Router::new()
        .route(
            "/v1/models",
            get(|headers: HeaderMap| async move {
                let auth = headers
                    .get(header::AUTHORIZATION)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                let model = match auth {
                    "Bearer std-key" => "std-discovered",
                    "Bearer zdr-key" => "zdr-discovered",
                    "Bearer work-key" => "work-discovered",
                    _ => "unknown-key",
                };
                Json(json!({ "data": [{ "id": model }] }))
            }),
        )
        .route(
            "/v1/responses",
            post(
                move |headers: HeaderMap,
                      AxumState(store): AxumState<RecordedCalls>,
                      Json(body): Json<Value>| async move {
                    let auth = headers
                        .get(header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_owned();
                    let input = body["input"].to_string();
                    let has_tool_output = input.contains("function_call_output");
                    store.lock().expect("lock").push((auth, body.clone()));
                    let output = if input.contains("SEARCH_SECRET") && !has_tool_output {
                        json!([{
                            "type": "function_call",
                            "id": "fc_s",
                            "call_id": "call_s",
                            "name": "search",
                            "arguments": "{\"query\":\"SECRET_TOKEN\"}"
                        }])
                    } else {
                        json!([{
                            "type": "message",
                            "content": [{ "type": "output_text", "text": "ok" }]
                        }])
                    };
                    Json(json!({ "output": output, "usage": { "total_tokens": 10 } }))
                },
            ),
        )
        .with_state(seen_clone);

    let (upstream_url, upstream_task) = serve(upstream).await;
    let dir = PathBuf::from(format!("/tmp/opencode/sun-profiles-{}", new_id()));
    let raw = format!(
        r#"
[server]
data_dir = "{dir}"

[llm]
base_url = "{upstream_url}/v1"
auto_discover_models = true
max_m_tokens = 0.0001
[[llm.models]]
id = "base-model"

[tools]
search = true

[mcp.servers.web-search]
url = "https://search.example.com/mcp"
enabled_by_default = false

[profiles.default]
name = "Standard"
default = true

[profiles.private]
name = "Private (ZDR)"
temporary_only = true
[profiles.private.llm]
api_key_env = "SUN_ZDR_API_KEY"
[profiles.private.tools]
disabled = ["current_location", "search"]
[profiles.private.mcp]
disabled = ["web-search"]

[profiles.work]
name = "Work"
[profiles.work.llm]
api_key_env = "SUN_WORK_KEY"
"#,
        dir = dir.display()
    );

    let secrets = Secrets {
        llm_api_key: Some("std-key".to_owned()),
        oidc_client_secret: None,
        extra_env: BTreeMap::from([
            ("SUN_ZDR_API_KEY".to_owned(), "zdr-key".to_owned()),
            ("SUN_WORK_KEY".to_owned(), "work-key".to_owned()),
        ]),
    };
    let state = AppState::new(
        dir.join("config.toml"),
        Config::parse_toml(&raw).expect("config"),
        secrets,
    )
    .expect("state");
    state.refresh_discovered_models().await;

    let (base, app_task) = serve(router(state.clone())).await;
    let client = reqwest::Client::new();

    // Home page shows profile selector + topbar pill and discovers Standard models.
    let home = client
        .get(&base)
        .send()
        .await
        .expect("home")
        .text()
        .await
        .expect("html");
    assert!(home.contains("id=\"profile-select\""));
    assert!(home.contains("id=\"profile-pill\""));
    assert!(home.contains("data-profile=\"default\""));
    assert!(home.contains("std-discovered"));
    assert!(!home.contains("zdr-discovered"));

    // Toggle current_timestamp OFF in `default`; must not affect `work`.
    assert_eq!(
        client
            .post(format!("{base}/api/tools"))
            .json(&json!({ "profile": "default", "name": "current_timestamp", "enabled": false }))
            .send()
            .await
            .expect("toggle tool")
            .status(),
        StatusCode::NO_CONTENT
    );

    // Send a message in `default` chat containing SECRET_TOKEN_STD.
    let std_stream = client
        .post(format!("{base}/api/stream"))
        .json(&json!({
            "profile": "default",
            "model": "base-model",
            "action": { "type": "send", "content": "Note SECRET_TOKEN_STD" }
        }))
        .send()
        .await
        .expect("std stream")
        .error_for_status()
        .expect("ok")
        .text()
        .await
        .expect("text");
    let std_chat_id = events(&std_stream)[0]["chat_id"]
        .as_str()
        .expect("std chat_id")
        .to_owned();

    // Switch active profile to `work` and create a chat with SECRET_TOKEN_WORK.
    let switch_work: Value = client
        .post(format!("{base}/api/profile"))
        .json(&json!({ "profile": "work" }))
        .send()
        .await
        .expect("switch work")
        .error_for_status()
        .expect("ok")
        .json()
        .await
        .expect("json");
    assert_eq!(switch_work["redirect"], "/");

    let work_home = client
        .get(&base)
        .send()
        .await
        .expect("work home")
        .text()
        .await
        .expect("html");
    assert!(work_home.contains("data-profile=\"work\""));
    assert!(work_home.contains("work-discovered"));
    // current_timestamp stays checked in `work` even though toggled off in `default`.
    assert!(work_home.contains("data-tool=\"current_timestamp\" checked"));

    let work_stream = client
        .post(format!("{base}/api/stream"))
        .json(&json!({
            "model": "base-model",
            "action": { "type": "send", "content": "Note SECRET_TOKEN_WORK" }
        }))
        .send()
        .await
        .expect("work stream")
        .error_for_status()
        .expect("ok")
        .text()
        .await
        .expect("text");
    let work_chat_id = events(&work_stream)[0]["chat_id"]
        .as_str()
        .expect("work chat_id")
        .to_owned();

    // Opening the `default` chat while active profile is `work` still activates `default`!
    let std_chat_html = client
        .get(format!("{base}/c/{std_chat_id}"))
        .send()
        .await
        .expect("std chat")
        .text()
        .await
        .expect("html");
    assert!(std_chat_html.contains("data-profile=\"default\""));
    assert!(!std_chat_html.contains("data-tool=\"current_timestamp\" checked"));

    // Sending a mismatched profile on an existing chat is rejected.
    assert_eq!(
        client
            .post(format!("{base}/api/stream"))
            .json(&json!({
                "chat_id": std_chat_id,
                "profile": "work",
                "action": { "type": "send", "content": "wrong profile" }
            }))
            .send()
            .await
            .expect("mismatched profile")
            .status(),
        StatusCode::BAD_REQUEST
    );

    // Search from `work` finds SECRET_TOKEN_WORK? Wait: current chat is excluded, so create a 2nd work chat and search.
    let work_search = client
        .post(format!("{base}/api/stream"))
        .json(&json!({
            "profile": "work",
            "model": "base-model",
            "action": { "type": "send", "content": "SEARCH_SECRET" }
        }))
        .send()
        .await
        .expect("work search")
        .error_for_status()
        .expect("ok")
        .text()
        .await
        .expect("text");
    let tool_end = events(&work_search)
        .into_iter()
        .find(|e| e["type"] == "tool_end")
        .expect("tool_end");
    let search_out = tool_end["output"].as_str().expect("output");
    assert!(search_out.contains("SECRET_TOKEN_WORK"));
    assert!(!search_out.contains("SECRET_TOKEN_STD"));

    // Switching from a saved chat to a `temporary_only` profile redirects to `/` without modifying the chat.
    let switch_priv: Value = client
        .post(format!("{base}/api/profile"))
        .json(&json!({ "profile": "private", "chat_id": work_chat_id }))
        .send()
        .await
        .expect("switch private")
        .error_for_status()
        .expect("ok")
        .json()
        .await
        .expect("json");
    assert_eq!(switch_priv["redirect"], "/");
    assert_eq!(
        state
            .storage()
            .get_chat("local", &work_chat_id)
            .await
            .expect("work chat")
            .profile
            .as_deref(),
        Some("work")
    );

    let priv_home = client
        .get(&base)
        .send()
        .await
        .expect("priv home")
        .text()
        .await
        .expect("html");
    assert!(priv_home.contains("data-profile=\"private\""));
    assert!(priv_home.contains("data-temporary-only=\"true\""));
    assert!(priv_home.contains("zdr-discovered"));
    assert!(!priv_home.contains("data-mcp=\"web-search\""));
    assert!(!priv_home.contains("data-tool=\"search\""));
    assert!(!priv_home.contains("data-tool=\"current_location\""));
    assert!(!priv_home.contains("id=\"schedule-form\""));

    // Non-temporary chat creation & streaming are blocked in `private`.
    assert_eq!(
        client
            .post(format!("{base}/api/chats"))
            .json(&json!({ "profile": "private" }))
            .send()
            .await
            .expect("blocked create")
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        client
            .post(format!("{base}/api/stream"))
            .json(&json!({
                "profile": "private",
                "model": "base-model",
                "action": { "type": "send", "content": "must be temp" }
            }))
            .send()
            .await
            .expect("blocked stream")
            .status(),
        StatusCode::BAD_REQUEST
    );

    // Temporary streaming works in `private` and uses SUN_ZDR_API_KEY.
    let priv_stream = client
        .post(format!("{base}/api/stream"))
        .json(&json!({
            "profile": "private",
            "model": "base-model",
            "temporary": [],
            "action": { "type": "send", "content": "private question" }
        }))
        .send()
        .await
        .expect("temp stream")
        .error_for_status()
        .expect("ok")
        .text()
        .await
        .expect("text");
    assert!(priv_stream.contains("\"type\":\"done\""));

    {
        let calls = seen.lock().expect("seen");
        let auths: Vec<&str> = calls.iter().map(|(a, _)| a.as_str()).collect();
        assert_eq!(
            auths,
            vec![
                "Bearer std-key",
                "Bearer work-key",
                "Bearer work-key",
                "Bearer work-key",
                "Bearer zdr-key",
            ]
        );
    }

    app_task.abort();
    upstream_task.abort();
    let _ = tokio::fs::remove_dir_all(dir).await;
}

#[tokio::test]
async fn mcp_read_only_and_glob_filters_with_shared_keys_and_chat_profile_switch() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let seen_tools: Arc<Mutex<Vec<Vec<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_clone = Arc::clone(&seen_tools);

    let mock = Router::new()
        .route(
            "/mcp",
            post(|headers: HeaderMap, Json(rpc): Json<Value>| async move {
                let auth = headers
                    .get(header::AUTHORIZATION)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                if auth != "Bearer shared-mcp-token" {
                    return StatusCode::UNAUTHORIZED.into_response();
                }
                let id = rpc.get("id").cloned().unwrap_or(Value::Null);
                let method = rpc.get("method").and_then(Value::as_str).unwrap_or("");
                let body = match method {
                    "initialize" => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "protocolVersion": "2025-11-25",
                            "capabilities": { "tools": {} },
                            "serverInfo": { "name": "infra", "version": "1.0" }
                        }
                    }),
                    "notifications/initialized" => return StatusCode::ACCEPTED.into_response(),
                    "tools/list" => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "tools": [
                                {
                                    "name": "get_pods",
                                    "inputSchema": { "type": "object" },
                                    "annotations": { "readOnlyHint": true }
                                },
                                {
                                    "name": "list_nodes",
                                    "inputSchema": { "type": "object" },
                                    "annotations": { "readOnlyHint": true }
                                },
                                {
                                    "name": "delete_pod",
                                    "inputSchema": { "type": "object" },
                                    "annotations": { "readOnlyHint": false }
                                },
                                {
                                    "name": "restart_deploy",
                                    "inputSchema": { "type": "object" }
                                }
                            ]
                        }
                    }),
                    _ => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": { "code": -32601, "message": "Unknown" }
                    }),
                };
                (
                    [
                        (
                            header::CONTENT_TYPE,
                            HeaderValue::from_static("application/json"),
                        ),
                        (
                            header::HeaderName::from_static("mcp-session-id"),
                            HeaderValue::from_static("s-1"),
                        ),
                    ],
                    Json(body),
                )
                    .into_response()
            }),
        )
        .route(
            "/v1/responses",
            post(
                move |AxumState(store): AxumState<Arc<Mutex<Vec<Vec<String>>>>>,
                      Json(body): Json<Value>| async move {
                    let names: Vec<String> = body["tools"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|t| t["name"].as_str().map(str::to_owned))
                        .filter(|n| n.starts_with("mcp__"))
                        .collect();
                    store.lock().expect("lock").push(names);
                    Json(json!({
                        "output": [{
                            "type": "message",
                            "content": [{ "type": "output_text", "text": "done" }]
                        }]
                    }))
                },
            ),
        )
        .with_state(seen_clone);

    let (mock_url, mock_task) = serve(mock).await;
    let dir = PathBuf::from(format!("/tmp/opencode/sun-mcp-ro-{}", new_id()));
    let raw = format!(
        r#"
[server]
data_dir = "{dir}"

[llm]
base_url = "{mock_url}/v1"
[[llm.models]]
id = "m1"

[mcp.servers.infra]
url = "{mock_url}/mcp"
enabled_by_default = false

[profiles.ro]
name = "Infra RO"
default = true
[profiles.ro.mcp.servers.infra]
read_only = true
allowed_tools = ["get_*"]

[profiles.rw]
name = "Infra RW"
[profiles.rw.mcp.servers.infra]
denied_tools = ["delete_*"]
"#,
        dir = dir.display()
    );

    let state = AppState::new(
        dir.join("config.toml"),
        Config::parse_toml(&raw).expect("config"),
        Secrets::default(),
    )
    .expect("state");
    let (base, app_task) = serve(router(state.clone())).await;
    let client = reqwest::Client::new();

    // Save bearer key and enable `infra` in `ro`.
    assert_eq!(
        client
            .post(format!("{base}/api/mcp"))
            .json(&json!({
                "profile": "ro",
                "name": "infra",
                "enabled": true,
                "auth_key": "shared-mcp-token"
            }))
            .send()
            .await
            .expect("mcp ro")
            .status(),
        StatusCode::NO_CONTENT
    );

    // Send a prompt in `ro` -> only `get_pods` is exposed.
    let ro_out = client
        .post(format!("{base}/api/stream"))
        .json(&json!({
            "profile": "ro",
            "model": "m1",
            "action": { "type": "send", "content": "check pods" }
        }))
        .send()
        .await
        .expect("ro stream")
        .error_for_status()
        .expect("ok")
        .text()
        .await
        .expect("text");
    let chat_id = events(&ro_out)[0]["chat_id"]
        .as_str()
        .expect("chat_id")
        .to_owned();

    // Switch that SAME chat from `ro` -> `rw` via /api/profile.
    let switched: Value = client
        .post(format!("{base}/api/profile"))
        .json(&json!({ "profile": "rw", "chat_id": chat_id }))
        .send()
        .await
        .expect("switch rw")
        .error_for_status()
        .expect("ok")
        .json()
        .await
        .expect("json");
    assert_eq!(switched["redirect"], format!("/c/{chat_id}"));

    // In `rw`, bearer key is shared (has_key = true), while enabled toggle starts off (per-profile).
    let rw_page = client
        .get(format!("{base}/c/{chat_id}"))
        .send()
        .await
        .expect("rw page")
        .text()
        .await
        .expect("html");
    assert!(rw_page.contains("Key set (type to update)"));
    assert!(!rw_page.contains("data-mcp=\"infra\" checked"));

    // Enable `infra` in `rw` (without re-entering the auth_key!).
    assert_eq!(
        client
            .post(format!("{base}/api/mcp"))
            .json(&json!({ "profile": "rw", "name": "infra", "enabled": true }))
            .send()
            .await
            .expect("enable rw")
            .status(),
        StatusCode::NO_CONTENT
    );

    // Continue the same chat in `rw` -> exposes get_pods, list_nodes, restart_deploy (not delete_pod).
    let _ = client
        .post(format!("{base}/api/stream"))
        .json(&json!({
            "chat_id": chat_id,
            "profile": "rw",
            "model": "m1",
            "action": { "type": "send", "content": "restart deploy" }
        }))
        .send()
        .await
        .expect("rw stream")
        .error_for_status()
        .expect("ok")
        .text()
        .await
        .expect("text");

    {
        let recorded = seen_tools.lock().expect("seen_tools");
        assert_eq!(recorded.len(), 2);
        assert_eq!(recorded[0], vec!["mcp__infra__get_pods"]);
        assert_eq!(
            recorded[1],
            vec![
                "mcp__infra__get_pods",
                "mcp__infra__list_nodes",
                "mcp__infra__restart_deploy",
            ]
        );
    }

    app_task.abort();
    mock_task.abort();
    let _ = tokio::fs::remove_dir_all(dir).await;
}

#[tokio::test]
async fn forbidden_page_shown_when_user_matches_zero_profiles() {
    let dir = PathBuf::from(format!("/tmp/opencode/sun-no-prof-{}", new_id()));
    let raw = format!(
        r#"
[server]
data_dir = "{dir}"

[profiles.sre]
groups = ["sre"]
[profiles.sre.llm]
base_url = "https://llm.example.com/v1"
[[profiles.sre.llm.models]]
id = "m1"
"#,
        dir = dir.display()
    );
    let state = AppState::new(
        dir.join("config.toml"),
        Config::parse_toml(&raw).expect("config"),
        Secrets::default(),
    )
    .expect("state");
    let (base, app_task) = serve(router(state)).await;
    let client = reqwest::Client::new();

    // Local user with auth disabled does not satisfy groups = ["sre"] -> 403 HTML page & 403 API.
    let page = client.get(&base).send().await.expect("get /");
    assert_eq!(page.status(), StatusCode::FORBIDDEN);
    let html = page.text().await.expect("html");
    assert!(html.contains("No profile is assigned"));

    let api = client
        .post(format!("{base}/api/chats"))
        .json(&json!({}))
        .send()
        .await
        .expect("post /api/chats");
    assert_eq!(api.status(), StatusCode::FORBIDDEN);

    app_task.abort();
    let _ = tokio::fs::remove_dir_all(dir).await;
}

#[tokio::test]
async fn scheduled_jobs_use_their_profile_and_block_temporary_only_profiles() {
    use crate::schedule::Scheduler;
    use chrono::{TimeDelta, Utc};

    let _ = rustls::crypto::ring::default_provider().install_default();
    let seen_auth: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_clone = Arc::clone(&seen_auth);

    let upstream = Router::new()
        .route(
            "/v1/responses",
            post(
                move |headers: HeaderMap,
                      AxumState(store): AxumState<Arc<Mutex<Vec<String>>>>,
                      Json(_body): Json<Value>| async move {
                    let auth = headers
                        .get(header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_owned();
                    store.lock().expect("lock").push(auth);
                    Json(json!({
                        "output": [{
                            "type": "message",
                            "content": [{ "type": "output_text", "text": "Scheduled profile reply" }]
                        }],
                        "usage": { "total_tokens": 5 }
                    }))
                },
            ),
        )
        .with_state(seen_clone);

    let (upstream_url, upstream_task) = serve(upstream).await;
    let dir = PathBuf::from(format!("/tmp/opencode/sun-sched-prof-{}", new_id()));
    let raw = format!(
        r#"
[server]
data_dir = "{dir}"

[llm]
base_url = "{upstream_url}/v1"
[[llm.models]]
id = "m1"

[profiles.default]
default = true

[profiles.work]
[profiles.work.llm]
api_key_env = "SUN_WORK_KEY"

[profiles.private]
temporary_only = true
[profiles.private.llm]
api_key_env = "SUN_ZDR_KEY"
"#,
        dir = dir.display()
    );
    let secrets = Secrets {
        llm_api_key: Some("std-key".to_owned()),
        oidc_client_secret: None,
        extra_env: BTreeMap::from([
            ("SUN_WORK_KEY".to_owned(), "work-key".to_owned()),
            ("SUN_ZDR_KEY".to_owned(), "zdr-key".to_owned()),
        ]),
    };
    let state = AppState::new(
        dir.join("config.toml"),
        Config::parse_toml(&raw).expect("config"),
        secrets,
    )
    .expect("state");
    let (base, app_task) = serve(router(state.clone())).await;
    let client = reqwest::Client::new();
    let run_at = Utc::now() + TimeDelta::seconds(1);

    // Scheduling under a temporary_only profile is rejected.
    assert_eq!(
        client
            .post(format!("{base}/api/schedules"))
            .json(&json!({
                "profile": "private",
                "prompt": "no persistence",
                "run_at": run_at,
            }))
            .send()
            .await
            .expect("sched private")
            .status(),
        StatusCode::BAD_REQUEST
    );

    // Scheduling under `work` succeeds, runs with SUN_WORK_KEY, and creates a `work` chat.
    assert_eq!(
        client
            .post(format!("{base}/api/schedules"))
            .json(&json!({
                "profile": "work",
                "prompt": "Work check",
                "run_at": run_at,
            }))
            .send()
            .await
            .expect("sched work")
            .status(),
        StatusCode::NO_CONTENT
    );

    let runner = tokio::spawn(Scheduler::run(state.clone()));
    tokio::time::timeout(std::time::Duration::from_secs(6), async {
        loop {
            let chats = state
                .storage()
                .list_sidebar("local")
                .await
                .expect("sidebar")
                .chats;
            if chats.len() == 1 {
                assert_eq!(chats[0].profile.as_deref(), Some("work"));
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("scheduled run completed");

    assert_eq!(*seen_auth.lock().expect("auth"), vec!["Bearer work-key"]);
    runner.abort();
    app_task.abort();
    upstream_task.abort();
    let _ = tokio::fs::remove_dir_all(dir).await;
}
