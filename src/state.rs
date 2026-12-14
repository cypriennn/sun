use crate::{
    auth::AuthManager,
    config::{Config, EffectiveConfig, LlmEndpoint, ModelConfig, Secrets},
    domain::{ProfileRuntime, UserContext},
    error::AppError,
    llm::{ChatCompletionRequest, LlmClient, LlmEvent},
    mcp::McpHub,
    schedule::Scheduler,
    storage::Storage,
    tools::PendingQuestions,
};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, RwLock},
    time::{Duration, SystemTime},
};
use tokio::sync::{Mutex, OwnedMutexGuard, mpsc};

#[derive(Clone)]
pub struct AppState {
    inner: Arc<AppStateInner>,
}

struct AppStateInner {
    config_path: PathBuf,
    config: RwLock<Arc<Config>>,
    secrets: Secrets,
    pub storage: Storage,
    pub llm: LlmClient,
    pub mcp: McpHub,
    pub questions: PendingQuestions,
    scheduler: Scheduler,
    auth: AuthManager,
    generations: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    discovered_models: RwLock<HashMap<LlmEndpoint, Vec<String>>>,
}

impl AppState {
    pub fn new(config_path: PathBuf, config: Config, secrets: Secrets) -> Result<Self, AppError> {
        let storage = Storage::new(config.server.data_dir.clone());
        let scheduler = Scheduler::new(&config.server.data_dir);
        let llm = LlmClient::new()?;
        let inner = AppStateInner {
            config_path,
            config: RwLock::new(Arc::new(config)),
            secrets,
            storage,
            llm,
            mcp: McpHub::new(),
            questions: PendingQuestions::new(),
            scheduler,
            auth: AuthManager::new()?,
            generations: Mutex::new(HashMap::new()),
            discovered_models: RwLock::new(HashMap::new()),
        };
        Ok(Self {
            inner: Arc::new(inner),
        })
    }

    pub fn config(&self) -> Arc<Config> {
        self.inner
            .config
            .read()
            .map(|g| Arc::clone(&g))
            .unwrap_or_else(|e| Arc::clone(&e.into_inner()))
    }

    pub fn secrets(&self) -> &Secrets {
        &self.inner.secrets
    }

    pub fn llm_api_key(&self, effective: &EffectiveConfig) -> Option<String> {
        self.inner
            .secrets
            .resolve_llm_api_key(effective.llm_api_key_env.as_deref())
    }

    pub fn storage(&self) -> &Storage {
        &self.inner.storage
    }

    pub fn llm(&self) -> &LlmClient {
        &self.inner.llm
    }

    pub fn mcp(&self) -> &McpHub {
        &self.inner.mcp
    }

    pub fn questions(&self) -> &PendingQuestions {
        &self.inner.questions
    }

    pub fn scheduler(&self) -> &Scheduler {
        &self.inner.scheduler
    }

    pub fn auth(&self) -> &AuthManager {
        &self.inner.auth
    }

    pub async fn generation_guard(&self, user_id: &str) -> Result<OwnedMutexGuard<()>, AppError> {
        let lock = self
            .inner
            .generations
            .lock()
            .await
            .entry(user_id.to_owned())
            .or_default()
            .clone();
        lock.try_lock_owned().map_err(|_| {
            AppError::TooManyRequests("a response is already running for this user".to_owned())
        })
    }

    pub fn effective_for(
        &self,
        user: &UserContext,
        requested: Option<&str>,
        fallback: Option<&str>,
        strict: bool,
    ) -> Result<EffectiveConfig, AppError> {
        let cfg = self.config();
        let discovered = self
            .inner
            .discovered_models
            .read()
            .map(|g| g.clone())
            .unwrap_or_default();
        cfg.effective_for(user, requested, fallback, strict, &discovered)
    }

    pub async fn stream_completion(
        &self,
        user: &UserContext,
        cfg: &EffectiveConfig,
        request: ChatCompletionRequest<'_>,
    ) -> Result<mpsc::Receiver<Result<LlmEvent, AppError>>, AppError> {
        let limit = cfg.max_tokens_limit();
        self.storage()
            .check_token_limit(&user.user_id, limit)
            .await?;
        let mut upstream = self.llm().stream_chat(request).await?;
        self.storage().begin_token_usage(&user.user_id).await?;
        let (tx, rx) = mpsc::channel(64);
        let state = self.clone();
        let uid = user.user_id.clone();
        tokio::spawn(async move {
            let mut usage = None;
            while let Some(event) = upstream.recv().await {
                match event {
                    Ok(LlmEvent::Usage(tokens)) => usage = Some(tokens),
                    other => {
                        let _ = tx.send(other).await;
                    }
                }
            }
            if let Err(err) = state.storage().record_token_usage(&uid, usage).await {
                let _ = tx.send(Err(err)).await;
            } else if limit.is_some() && usage.is_none() {
                let _ = tx.send(Err(AppError::Upstream("provider did not report token usage; further requests are blocked by the quota".to_owned()))).await;
            }
        });
        Ok(rx)
    }

    pub fn resolve_selection(
        &self,
        cfg: &EffectiveConfig,
        requested_model: Option<&str>,
        requested_reasoning: Option<&str>,
        runtime: &ProfileRuntime,
        strict: bool,
    ) -> Result<(Option<ModelConfig>, Option<String>), AppError> {
        let models = &cfg.models;
        if models.is_empty() {
            if strict && requested_model.is_some() {
                return Err(AppError::BadRequest(
                    "no models configured in config.toml".to_owned(),
                ));
            }
            return Ok((None, None));
        }

        let chosen = if let Some(req_id) = requested_model.filter(|s| !s.is_empty()) {
            match models.iter().find(|m| m.id == req_id) {
                Some(m) => m.clone(),
                None if strict => {
                    return Err(AppError::BadRequest(format!(
                        "model '{req_id}' is not allowed by profile '{}'",
                        cfg.profile_id
                    )));
                }
                None => self.default_model(cfg, models, runtime),
            }
        } else {
            self.default_model(cfg, models, runtime)
        };

        let allowed_tags = chosen.effective_reasoning_tags(&cfg.reasoning_tags);
        let reasoning = if allowed_tags.is_empty() {
            None
        } else if let Some(req_r) = requested_reasoning {
            if req_r.is_empty() {
                None
            } else if allowed_tags.iter().any(|t| t == req_r) {
                Some(req_r.to_owned())
            } else if strict {
                return Err(AppError::BadRequest(format!(
                    "reasoning tag '{req_r}' is not allowed for model '{}'",
                    chosen.id
                )));
            } else {
                chosen
                    .default_reasoning
                    .clone()
                    .filter(|d| allowed_tags.contains(d))
            }
        } else {
            runtime
                .last_reasoning
                .as_ref()
                .filter(|r| allowed_tags.contains(r))
                .cloned()
                .or_else(|| {
                    chosen
                        .default_reasoning
                        .clone()
                        .filter(|d| allowed_tags.contains(d))
                })
        };

        Ok((Some(chosen), reasoning))
    }

    fn default_model(
        &self,
        cfg: &EffectiveConfig,
        models: &[ModelConfig],
        runtime: &ProfileRuntime,
    ) -> ModelConfig {
        runtime
            .last_model
            .as_deref()
            .and_then(|id| models.iter().find(|m| m.id == id))
            .or_else(|| {
                cfg.default_model
                    .as_deref()
                    .and_then(|id| models.iter().find(|m| m.id == id))
            })
            .or_else(|| models.first())
            .cloned()
            .expect("non-empty models")
    }

    pub async fn refresh_discovered_models(&self) {
        let endpoints = self.config().auto_discover_endpoints();
        if endpoints.is_empty() {
            if let Ok(mut guard) = self.inner.discovered_models.write() {
                guard.clear();
            }
            return;
        }
        let prev = self
            .inner
            .discovered_models
            .read()
            .map(|g| g.clone())
            .unwrap_or_default();
        let mut next = HashMap::with_capacity(endpoints.len());
        for ep in endpoints {
            let api_key = self
                .inner
                .secrets
                .resolve_llm_api_key(ep.api_key_env.as_deref());
            match self
                .inner
                .llm
                .discover_models(&ep.base_url, api_key.as_deref())
                .await
            {
                Ok(ids) => {
                    next.insert(ep, ids);
                }
                Err(_) => {
                    if let Some(existing) = prev.get(&ep) {
                        next.insert(ep, existing.clone());
                    }
                }
            }
        }
        if let Ok(mut guard) = self.inner.discovered_models.write() {
            *guard = next;
        }
    }

    pub fn spawn_config_watcher(&self) {
        let state = self.clone();
        tokio::spawn(async move {
            let mut last_sig = file_signature(&state.inner.config_path).await;
            let mut interval = tokio::time::interval(Duration::from_millis(500));
            loop {
                interval.tick().await;
                let sig = file_signature(&state.inner.config_path).await;
                if sig.is_none() || sig == last_sig {
                    continue;
                }
                last_sig = sig;
                match Config::load(&state.inner.config_path).await {
                    Ok(new_cfg) => {
                        let prev = state.config();
                        let prev_eps = prev.auto_discover_endpoints();
                        let next_eps = new_cfg.auto_discover_endpoints();
                        let need_discover = !next_eps.is_empty() && next_eps != prev_eps;
                        let clear_discover = next_eps.is_empty();
                        let auth_changed = new_cfg.auth != prev.auth;
                        if auth_changed {
                            state.inner.auth.invalidate().await;
                        }
                        state
                            .inner
                            .mcp
                            .prune_stale(&new_cfg.all_configured_mcp(), auth_changed)
                            .await;
                        if let Ok(mut guard) = state.inner.config.write() {
                            *guard = Arc::new(new_cfg);
                        }
                        if need_discover {
                            state.refresh_discovered_models().await;
                        } else if clear_discover
                            && let Ok(mut guard) = state.inner.discovered_models.write()
                        {
                            guard.clear();
                        }
                    }
                    Err(err) => {
                        eprintln!("config reload skipped: {err}");
                    }
                }
            }
        });
    }
}

async fn file_signature(path: &PathBuf) -> Option<(Option<SystemTime>, u64)> {
    let meta = tokio::fs::metadata(path).await.ok()?;
    Some((meta.modified().ok(), meta.len()))
}
