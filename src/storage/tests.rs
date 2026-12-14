use super::{Storage, new_id};
use std::{path::PathBuf, sync::Arc};

#[tokio::test]
async fn usage_and_preferences_survive_concurrent_changes_and_restarts() {
    let dir = PathBuf::from(format!("/tmp/opencode/sun-usage-{}", new_id()));
    let store = Arc::new(Storage::new(dir.clone()));
    let mut tasks = Vec::new();
    for i in 0..10 {
        let store = Arc::clone(&store);
        tasks.push(tokio::spawn(async move {
            store.begin_token_usage("alice").await.expect("begin");
            store
                .record_token_usage("alice", Some(10))
                .await
                .expect("usage");
            store
                .update_mcp_state(
                    "alice",
                    "default",
                    &format!("mcp-{i}"),
                    Some(true),
                    Some(Some(format!("key-{i}"))),
                )
                .await
                .expect("preferences");
        }));
    }
    for task in tasks {
        task.await.expect("task");
    }
    let restarted = Storage::new(dir.clone());
    assert!(
        restarted
            .check_token_limit("alice", Some(100))
            .await
            .is_err()
    );
    assert!(
        restarted
            .check_token_limit("alice", Some(101))
            .await
            .is_ok()
    );
    assert!(restarted.check_token_limit("bob", Some(1)).await.is_ok());
    let alice_runtime = restarted.get_user_runtime("alice").await.expect("runtime");
    assert_eq!(alice_runtime.profile("default").mcp_enabled.len(), 10);
    assert_eq!(alice_runtime.mcp_auth_keys.len(), 10);
    restarted.begin_token_usage("bob").await.expect("pending");
    assert!(restarted.check_token_limit("bob", Some(1)).await.is_err());
    restarted
        .record_token_usage("bob", None)
        .await
        .expect("unreported");
    restarted
        .record_token_usage("bob", Some(1))
        .await
        .expect("known usage");
    assert!(
        restarted
            .check_token_limit("bob", Some(1_000))
            .await
            .is_err()
    );
    let runtime_json: serde_json::Value = serde_json::from_slice(
        &tokio::fs::read(dir.join("users/alice/runtime.json"))
            .await
            .expect("read"),
    )
    .expect("json");
    assert!(runtime_json.get("total_tokens").is_none());
    tokio::fs::remove_dir_all(dir).await.expect("cleanup");
}

#[tokio::test]
async fn isolated_per_user_and_per_chat_storage() {
    let tmp = PathBuf::from(format!("/tmp/opencode/sun-test-{}", new_id()));
    let store = Storage::new(tmp.clone());

    let chat_a = store
        .create_chat(
            "alice",
            Some("default".to_owned()),
            "gpt-4.1-mini".to_owned(),
            None,
            Some("ops".to_owned()),
        )
        .await
        .expect("create alice chat");
    let _chat_b = store
        .create_chat(
            "bob",
            Some("default".to_owned()),
            "gpt-4.1-mini".to_owned(),
            None,
            None,
        )
        .await
        .expect("create bob chat");

    assert!(store.get_chat("bob", &chat_a.id).await.is_err());

    let alice_sidebar = store.list_sidebar("alice").await.expect("alice sidebar");
    assert_eq!(alice_sidebar.folders, vec!["ops".to_owned()]);
    assert_eq!(alice_sidebar.chats.len(), 1);
    assert_eq!(alice_sidebar.chats[0].profile.as_deref(), Some("default"));

    store
        .delete_chat("alice", &chat_a.id)
        .await
        .expect("delete");
    assert!(store.get_chat("alice", &chat_a.id).await.is_err());

    let _ = tokio::fs::remove_dir_all(&tmp).await;
}
