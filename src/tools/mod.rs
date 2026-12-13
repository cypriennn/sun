mod shared;
mod spec;

pub use spec::builtin_tool_spec;

use crate::{
    config::EffectiveConfig, domain::BuiltinTool, error::AppError, state::AppState, storage::new_id,
};
use axum::body::Bytes;
use chrono::{FixedOffset, SecondsFormat, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::HashMap, convert::Infallible, time::Duration};
use tokio::sync::{Mutex, mpsc, oneshot};

struct PendingEntry {
    user_id: String,
    chat_id: String,
    tx: oneshot::Sender<String>,
}

#[derive(Default)]
pub struct PendingQuestions {
    entries: Mutex<HashMap<String, PendingEntry>>,
}

impl PendingQuestions {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn register(
        &self,
        user_id: &str,
        chat_id: &str,
    ) -> (String, oneshot::Receiver<String>) {
        let id = new_id();
        let (tx, rx) = oneshot::channel();
        self.entries.lock().await.insert(
            id.clone(),
            PendingEntry {
                user_id: user_id.to_owned(),
                chat_id: chat_id.to_owned(),
                tx,
            },
        );
        (id, rx)
    }

    pub async fn answer(
        &self,
        user_id: &str,
        chat_id: &str,
        question_id: &str,
        answer: String,
    ) -> Result<(), AppError> {
        let mut guard = self.entries.lock().await;
        let Some(existing) = guard.get(question_id) else {
            return Err(AppError::NotFound(
                "question expired or not found".to_owned(),
            ));
        };
        if existing.user_id != user_id || existing.chat_id != chat_id {
            return Err(AppError::NotFound("question not found".to_owned()));
        }
        if let Some(entry) = guard.remove(question_id) {
            let _ = entry.tx.send(answer);
        }
        Ok(())
    }

    pub async fn remove(&self, question_id: &str) {
        self.entries.lock().await.remove(question_id);
    }
}

pub struct BuiltinOutcome {
    pub output: String,
    pub shared_changed: bool,
}

#[derive(Deserialize)]
struct AskUserArgs {
    question: String,
    mode: Option<AskUserMode>,
    #[serde(default)]
    options: Vec<String>,
}

#[derive(Clone, Copy, Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum AskUserMode {
    Single,
    Multiple,
    Text,
}

#[derive(Deserialize)]
struct SearchArgs {
    query: String,
}

#[derive(Deserialize)]
pub struct BrowserTimeZone {
    timezone: String,
    utc_offset_minutes: i16,
}

#[derive(Deserialize)]
struct BrowserLocation {
    latitude: f64,
    longitude: f64,
}

async fn ask_browser(
    state: &AppState,
    user_id: &str,
    chat_id: &str,
    mut event: Value,
    tx: &mpsc::Sender<Result<Bytes, Infallible>>,
) -> Result<Option<String>, AppError> {
    let (id, rx) = state.questions().register(user_id, chat_id).await;
    event["question_id"] = json!(id);
    let mut bytes = serde_json::to_vec(&event)?;
    bytes.push(b'\n');
    let answer = if tx.send(Ok(Bytes::from(bytes))).await.is_ok() {
        tokio::select! {
            answer = rx => answer.ok(),
            () = tx.closed() => None,
            () = tokio::time::sleep(Duration::from_secs(600)) => None,
        }
    } else {
        None
    };
    state.questions().remove(&id).await;
    Ok(answer)
}

pub async fn execute_builtin(
    state: &AppState,
    cfg: &EffectiveConfig,
    (user_id, chat_id, search_folder): (&str, &str, Option<&str>),
    tool: BuiltinTool,
    raw_args: &str,
    stream_tx: &mpsc::Sender<Result<Bytes, Infallible>>,
    browser_time_zone: Option<&BrowserTimeZone>,
) -> Result<BuiltinOutcome, AppError> {
    let text = |output: String| BuiltinOutcome {
        output,
        shared_changed: false,
    };
    match tool {
        BuiltinTool::CurrentTimestamp => {
            let now = Utc::now();
            let mut payload = json!({
                "utc": now.to_rfc3339_opts(SecondsFormat::Secs, true),
                "unix_seconds": now.timestamp(),
                "unix_millis": now.timestamp_millis(),
                "weekday": now.format("%A").to_string(),
            });
            if let Some(zone) = browser_time_zone.filter(|zone| {
                !zone.timezone.is_empty()
                    && zone.timezone.len() <= 64
                    && zone
                        .timezone
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"/_+-".contains(&b))
                    && (-720..=840).contains(&zone.utc_offset_minutes)
            }) && let Some(offset) =
                FixedOffset::east_opt(i32::from(zone.utc_offset_minutes) * 60)
            {
                let local = now.with_timezone(&offset);
                payload["timezone"] = json!(zone.timezone);
                payload["utc_offset_minutes"] = json!(zone.utc_offset_minutes);
                payload["local"] = json!(local.to_rfc3339_opts(SecondsFormat::Secs, false));
                payload["local_weekday"] = json!(local.format("%A").to_string());
            }
            Ok(text(payload.to_string()))
        }
        BuiltinTool::Shared => shared::execute_shared(state, cfg, user_id, chat_id, raw_args).await,
        BuiltinTool::AskUser => {
            let args: AskUserArgs = parse_json_args(raw_args)?;
            let question = args.question.trim();
            if question.is_empty() {
                return Err(AppError::BadRequest(
                    "question must not be empty".to_owned(),
                ));
            }
            let options: Vec<String> = args
                .options
                .into_iter()
                .map(|o| o.trim().to_owned())
                .filter(|o| !o.is_empty())
                .take(6)
                .collect();
            if matches!(args.mode, Some(AskUserMode::Single | AskUserMode::Multiple))
                && options.is_empty()
            {
                return Err(AppError::BadRequest(
                    "choice questions require at least one nonempty option".to_owned(),
                ));
            }

            let answer = ask_browser(
                state,
                user_id,
                chat_id,
                json!({
                    "type": "ask_user",
                    "question": question,
                    "options": options,
                    "mode": args.mode,
                }),
                stream_tx,
            )
            .await?;
            Ok(text(
                answer
                    .map(|ans| format!("User answered: {ans}"))
                    .unwrap_or_else(|| "No answer received.".to_owned()),
            ))
        }
        BuiltinTool::Search => {
            let args: SearchArgs = parse_json_args(raw_args)?;
            let hits = state
                .storage()
                .search_other_chats(
                    user_id,
                    chat_id,
                    search_folder,
                    (&cfg.profile_id, cfg.is_default_profile),
                    &args.query,
                )
                .await?;
            Ok(BuiltinOutcome {
                output: serde_json::to_string(&hits)?,
                shared_changed: false,
            })
        }
        BuiltinTool::CurrentLocation => {
            let answer = ask_browser(
                state,
                user_id,
                chat_id,
                json!({"type": "current_location"}),
                stream_tx,
            )
            .await?;
            let Some(location) = answer
                .as_deref()
                .and_then(|raw| serde_json::from_str::<BrowserLocation>(raw).ok())
                .filter(|location| {
                    (-90.0..=90.0).contains(&location.latitude)
                        && (-180.0..=180.0).contains(&location.longitude)
                })
            else {
                return Ok(text("Browser location was not shared.".to_owned()));
            };
            Ok(text(
                json!({
                    "latitude": (location.latitude * 100.0).round() / 100.0,
                    "longitude": (location.longitude * 100.0).round() / 100.0,
                })
                .to_string(),
            ))
        }
        BuiltinTool::ForkChat | BuiltinTool::SchedulePrompt => {
            Err(AppError::NotFound("not a model tool".to_owned()))
        }
    }
}

pub(super) fn parse_json_args<T: serde::de::DeserializeOwned>(raw: &str) -> Result<T, AppError> {
    let trimmed = raw.trim();
    let effective = if trimmed.is_empty() { "{}" } else { trimmed };
    let val: Value = serde_json::from_str(effective)
        .map_err(|e| AppError::BadRequest(format!("invalid tool arguments: {e}")))?;
    serde_json::from_value(val)
        .map_err(|e| AppError::BadRequest(format!("invalid tool arguments: {e}")))
}
