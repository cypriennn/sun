use super::mime::{detect_image_mime, guess_non_image_mime};
use crate::domain::AttachmentKind;
use std::{
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};
use tokio::io::AsyncReadExt;
use xberg::{ExtractInput, ExtractionConfig};

pub async fn extract_document_text(path: &Path) -> Option<String> {
    let cfg = ExtractionConfig {
        use_cache: false,
        disable_ocr: true,
        ..Default::default()
    };
    let uri = path.to_string_lossy().into_owned();
    if let Ok(res) = xberg::extract(ExtractInput::from_uri(uri), &cfg).await {
        let parts: Vec<&str> = res
            .results
            .iter()
            .map(|d| d.content.trim())
            .filter(|s| !s.is_empty())
            .collect();
        if !parts.is_empty() {
            return Some(parts.join("\n\n"));
        }
    }

    let meta = tokio::fs::metadata(path).await.ok()?;
    if meta.len() == 0 || meta.len() > 8 * 1024 * 1024 {
        return None;
    }
    let bytes = tokio::fs::read(path).await.ok()?;
    if bytes.contains(&0) {
        return None;
    }
    std::str::from_utf8(&bytes)
        .ok()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

pub(super) fn extracted_cache_path(extracted_dir: &Path, safe_name: &str) -> PathBuf {
    extracted_dir.join(format!("{safe_name}.txt"))
}

pub(super) async fn classify_stored_file(
    safe_name: &str,
    head: &[u8],
    extracted_dir: &Path,
) -> (String, AttachmentKind) {
    if let Some(img_mime) = detect_image_mime(safe_name, None, head) {
        return (img_mime, AttachmentKind::Image);
    }
    let mime = guess_non_image_mime(safe_name, None);
    let has_extracted = tokio::fs::metadata(extracted_cache_path(extracted_dir, safe_name))
        .await
        .is_ok();
    let kind = if has_extracted {
        AttachmentKind::Document
    } else {
        AttachmentKind::File
    };
    (mime, kind)
}

pub(super) fn file_updated_at(meta: &std::fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

pub(super) async fn read_head(path: &Path) -> Vec<u8> {
    let Ok(mut f) = tokio::fs::File::open(path).await else {
        return Vec::new();
    };
    let mut buf = vec![0_u8; 64];
    let n = f.read(&mut buf).await.unwrap_or(0);
    buf.truncate(n);
    buf
}
