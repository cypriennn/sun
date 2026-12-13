use crate::error::AppError;
use std::collections::HashSet;

pub fn sanitize_filename(raw: &str) -> Result<String, AppError> {
    let base = raw
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .trim()
        .trim_start_matches('.');
    let clean: String = base
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '/' | '\\' | '\0'))
        .collect();
    let clean = clean.trim();
    if clean.is_empty() || clean == "." || clean == ".." {
        return Err(AppError::BadRequest("invalid file name".to_owned()));
    }
    if clean.chars().count() <= 128 {
        return Ok(clean.to_owned());
    }
    if let Some((stem, ext)) = clean.rsplit_once('.')
        && ext.len() <= 16
    {
        let keep = 127_usize.saturating_sub(ext.len());
        let short_stem: String = stem.chars().take(keep).collect();
        return Ok(format!("{short_stem}.{ext}"));
    }
    Ok(clean.chars().take(128).collect())
}

fn numbered_filename(safe_name: &str, n: usize) -> String {
    let suffix = format!("-{n}");
    if let Some((stem, ext)) = safe_name.rsplit_once('.')
        && !stem.is_empty()
        && !ext.is_empty()
        && ext.len() <= 16
    {
        let keep = 128_usize.saturating_sub(suffix.len() + 1 + ext.chars().count());
        let short_stem: String = stem.chars().take(keep).collect();
        return format!("{short_stem}{suffix}.{ext}");
    }
    let keep = 128_usize.saturating_sub(suffix.len());
    let short_base: String = safe_name.chars().take(keep).collect();
    format!("{short_base}{suffix}")
}

pub(super) fn unique_filename(safe_name: &str, used: &HashSet<String>) -> String {
    if !used.contains(safe_name) {
        return safe_name.to_owned();
    }
    for n in 2_usize.. {
        let candidate = numbered_filename(safe_name, n);
        if !used.contains(&candidate) {
            return candidate;
        }
    }
    unreachable!("finite set of existing filenames")
}

pub fn detect_image_mime(
    filename: &str,
    declared_mime: Option<&str>,
    head: &[u8],
) -> Option<String> {
    if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some("image/png".to_owned());
    }
    if head.starts_with(b"\xff\xd8\xff") {
        return Some("image/jpeg".to_owned());
    }
    if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") {
        return Some("image/gif".to_owned());
    }
    if head.len() >= 12 && &head[0..4] == b"RIFF" && &head[8..12] == b"WEBP" {
        return Some("image/webp".to_owned());
    }
    if head.len() >= 14 && &head[0..2] == b"BM" {
        return Some("image/bmp".to_owned());
    }
    if head.starts_with(b"II*\x00") || head.starts_with(b"MM\x00*") {
        return Some("image/tiff".to_owned());
    }
    if head.starts_with(b"\x00\x00\x01\x00") {
        return Some("image/x-icon".to_owned());
    }
    if head.starts_with(b"\xff\x0a") || head.starts_with(b"\x00\x00\x00\x0cJXL ") {
        return Some("image/jxl".to_owned());
    }
    if head.starts_with(b"qoif") {
        return Some("image/qoi".to_owned());
    }
    if head.len() >= 12 && &head[4..8] == b"ftyp" {
        match &head[8..12] {
            b"avif" | b"avis" => return Some("image/avif".to_owned()),
            b"heic" | b"heix" | b"hevc" | b"hevx" => return Some("image/heic".to_owned()),
            b"mif1" | b"msf1" => return Some("image/heif".to_owned()),
            _ => {}
        }
    }

    let ext = filename
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    let by_ext = match ext.as_str() {
        "png" => Some("image/png"),
        "apng" => Some("image/apng"),
        "jpg" | "jpeg" | "jfif" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "svg" | "svgz" => Some("image/svg+xml"),
        "bmp" => Some("image/bmp"),
        "ico" | "cur" => Some("image/x-icon"),
        "tif" | "tiff" => Some("image/tiff"),
        "avif" => Some("image/avif"),
        "heic" => Some("image/heic"),
        "heif" => Some("image/heif"),
        "jxl" => Some("image/jxl"),
        "qoi" => Some("image/qoi"),
        "pbm" | "pgm" | "ppm" | "pnm" => Some("image/x-portable-anymap"),
        "tga" => Some("image/x-tga"),
        "dds" => Some("image/vnd-ms.dds"),
        _ => None,
    };
    if let Some(m) = by_ext {
        return Some(m.to_owned());
    }

    declared_mime
        .and_then(|m| m.split(';').next())
        .map(str::trim)
        .filter(|m| m.to_ascii_lowercase().starts_with("image/"))
        .map(str::to_ascii_lowercase)
}

pub fn guess_non_image_mime(filename: &str, declared_mime: Option<&str>) -> String {
    let ext = filename
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    let known = match ext.as_str() {
        "pdf" => Some("application/pdf"),
        "md" | "markdown" => Some("text/markdown"),
        "txt" | "log" => Some("text/plain"),
        "yml" | "yaml" => Some("application/yaml"),
        "json" => Some("application/json"),
        "toml" => Some("application/toml"),
        "csv" => Some("text/csv"),
        "tsv" => Some("text/tab-separated-values"),
        "html" | "htm" => Some("text/html"),
        "xml" => Some("application/xml"),
        "zip" => Some("application/zip"),
        "tar" => Some("application/x-tar"),
        "gz" | "tgz" => Some("application/gzip"),
        "7z" => Some("application/x-7z-compressed"),
        "docx" => Some("application/vnd.openxmlformats-officedocument.wordprocessingml.document"),
        "xlsx" => Some("application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"),
        "pptx" => Some("application/vnd.openxmlformats-officedocument.presentationml.presentation"),
        "odt" => Some("application/vnd.oasis.opendocument.text"),
        "epub" => Some("application/epub+zip"),
        "rtf" => Some("application/rtf"),
        "eml" => Some("message/rfc822"),
        _ => None,
    };
    if let Some(m) = known {
        return m.to_owned();
    }
    declared_mime
        .and_then(|m| m.split(';').next())
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .unwrap_or("application/octet-stream")
        .to_owned()
}
