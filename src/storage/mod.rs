mod chats;
mod folders;
#[cfg(test)]
mod tests;
mod user;

pub use chats::SidebarData;

use crate::{
    domain::{ChatSummary, SearchScope},
    error::AppError,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    io::Read,
    path::{Path, PathBuf},
    sync::{
        Arc, RwLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::AsyncWriteExt,
    sync::{Mutex, OwnedMutexGuard},
};

static ID_COUNTER: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct UserIndex {
    #[serde(default)]
    pub(super) folders: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) folder_search: BTreeMap<String, SearchScope>,
    #[serde(default)]
    pub(super) chats: Vec<ChatSummary>,
}

#[derive(Debug)]
pub struct Storage {
    pub(super) base_dir: PathBuf,
    pub(super) indices: RwLock<HashMap<String, UserIndex>>,
    mutations: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

pub fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

pub fn new_id() -> String {
    let ts = now_millis();
    let seq = ID_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut rnd = [0_u8; 5];
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        let _ = f.read_exact(&mut rnd);
    }
    let mixed = u64::from_be_bytes([0, 0, 0, rnd[0], rnd[1], rnd[2], rnd[3], rnd[4]]) ^ seq;
    format!(
        "{:012x}{:010x}",
        ts & 0xffff_ffff_ffff,
        mixed & 0xff_ffff_ffff
    )
}

pub fn validate_id(id: &str) -> Result<(), AppError> {
    if id.is_empty()
        || id.len() > 64
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(AppError::BadRequest("invalid identifier".to_owned()));
    }
    Ok(())
}

pub fn sanitize_folder(raw: &str) -> Result<String, AppError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 64 || trimmed.chars().any(char::is_control) {
        return Err(AppError::BadRequest("invalid folder name".to_owned()));
    }
    Ok(trimmed.to_owned())
}

impl Storage {
    pub fn new(base_dir: PathBuf) -> Self {
        Self {
            base_dir,
            indices: RwLock::new(HashMap::new()),
            mutations: Mutex::new(HashMap::new()),
        }
    }

    pub(super) async fn mutation_guard(&self, user_id: &str) -> OwnedMutexGuard<()> {
        let lock = self
            .mutations
            .lock()
            .await
            .entry(user_id.to_owned())
            .or_default()
            .clone();
        lock.lock_owned().await
    }

    pub(super) fn user_dir(&self, user_id: &str) -> Result<PathBuf, AppError> {
        validate_id(user_id)?;
        Ok(self.base_dir.join("users").join(user_id))
    }

    pub(super) fn chat_dir(&self, user_id: &str, chat_id: &str) -> Result<PathBuf, AppError> {
        validate_id(chat_id)?;
        Ok(self.user_dir(user_id)?.join("chats").join(chat_id))
    }

    pub(super) fn chat_path(&self, user_id: &str, chat_id: &str) -> Result<PathBuf, AppError> {
        Ok(self.chat_dir(user_id, chat_id)?.join("chat.json"))
    }

    pub fn shared_dir(&self, user_id: &str, chat_id: &str) -> Result<PathBuf, AppError> {
        Ok(self.chat_dir(user_id, chat_id)?.join("shared"))
    }

    pub fn extracted_dir(&self, user_id: &str, chat_id: &str) -> Result<PathBuf, AppError> {
        Ok(self.chat_dir(user_id, chat_id)?.join("extracted"))
    }

    pub(crate) async fn read_json<T: DeserializeOwned>(path: &Path) -> Result<Option<T>, AppError> {
        match tokio::fs::read(path).await {
            Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(AppError::Internal(e.to_string())),
        }
    }

    pub(crate) async fn write_json_atomic<T: Serialize>(
        path: &Path,
        value: &T,
    ) -> Result<(), AppError> {
        if let Some(parent) = path.parent() {
            let mut builder = tokio::fs::DirBuilder::new();
            builder.recursive(true).mode(0o700).create(parent).await?;
        }
        let seq = ID_COUNTER.fetch_add(1, Ordering::Relaxed);
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("data.json");
        let tmp = path.with_file_name(format!(".{name}.{seq}.tmp"));
        let mut options = tokio::fs::OpenOptions::new();
        options.write(true).create_new(true).mode(0o600);
        let mut file = options.open(&tmp).await?;
        file.write_all(&serde_json::to_vec(value)?).await?;
        file.flush().await?;
        drop(file);
        tokio::fs::rename(&tmp, path).await?;
        Ok(())
    }
}
