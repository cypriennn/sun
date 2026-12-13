use super::{detect_image_mime, extract_document_text, mime::unique_filename, sanitize_filename};
use crate::storage::new_id;
use std::{collections::HashSet, path::PathBuf};

fn minimal_stored_zip(entry_name: &str, data: &[u8]) -> Vec<u8> {
    let crc = crc32(data);
    let name_b = entry_name.as_bytes();
    let name_len = u16::try_from(name_b.len()).expect("name len");
    let size = u32::try_from(data.len()).expect("data len");

    let mut out = Vec::new();
    out.extend_from_slice(&0x0403_4b50_u32.to_le_bytes());
    out.extend_from_slice(&20_u16.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&crc.to_le_bytes());
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&name_len.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(name_b);
    out.extend_from_slice(data);

    let cd_offset = u32::try_from(out.len()).expect("cd offset");
    out.extend_from_slice(&0x0201_4b50_u32.to_le_bytes());
    out.extend_from_slice(&20_u16.to_le_bytes());
    out.extend_from_slice(&20_u16.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&crc.to_le_bytes());
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&name_len.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&0_u32.to_le_bytes());
    out.extend_from_slice(&0_u32.to_le_bytes());
    out.extend_from_slice(name_b);

    let cd_size = u32::try_from(out.len()).expect("end") - cd_offset;
    out.extend_from_slice(&0x0605_4b50_u32.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffff_u32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

fn minimal_pdf(text: &str) -> Vec<u8> {
    let stream = format!("BT /F1 12 Tf 72 720 Td ({text}) Tj ET");
    let objs = [
        "1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n".to_owned(),
        "2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n".to_owned(),
        "3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >> endobj\n".to_owned(),
        format!(
            "4 0 obj << /Length {} >> stream\n{stream}\nendstream endobj\n",
            stream.len()
        ),
        "5 0 obj << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> endobj\n".to_owned(),
    ];
    let mut pdf = String::from("%PDF-1.4\n");
    let mut offsets = Vec::with_capacity(objs.len());
    for obj in &objs {
        offsets.push(pdf.len());
        pdf.push_str(obj);
    }
    let xref_pos = pdf.len();
    pdf.push_str("xref\n0 6\n0000000000 65535 f \n");
    for off in offsets {
        pdf.push_str(&format!("{off:010} 00000 n \n"));
    }
    pdf.push_str(&format!(
        "trailer << /Size 6 /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n"
    ));
    pdf.into_bytes()
}

#[test]
fn detects_all_image_formats_and_sanitizes_names() {
    assert_eq!(
        detect_image_mime("photo.heic", None, b"").as_deref(),
        Some("image/heic")
    );
    assert_eq!(
        detect_image_mime("raw.bin", None, b"\x89PNG\r\n\x1a\nxxxx").as_deref(),
        Some("image/png")
    );
    assert_eq!(
        detect_image_mime("pic", Some("image/webp; charset=binary"), b"").as_deref(),
        Some("image/webp")
    );
    assert!(detect_image_mime("notes.md", None, b"# title").is_none());
    assert_eq!(
        sanitize_filename("../../etc/passwd").expect("sanitized"),
        "passwd"
    );
    assert!(sanitize_filename("...").is_err());
}

#[test]
fn generates_unique_valid_filenames_within_length_limit() {
    let mut used = HashSet::new();
    assert_eq!(unique_filename("image.png", &used), "image.png");
    used.insert("image.png".to_owned());
    assert_eq!(unique_filename("image.png", &used), "image-2.png");
    used.insert("image-2.png".to_owned());
    assert_eq!(unique_filename("image.png", &used), "image-3.png");

    used.insert("README".to_owned());
    assert_eq!(unique_filename("README", &used), "README-2");

    used.insert("archive.tar.gz".to_owned());
    assert_eq!(unique_filename("archive.tar.gz", &used), "archive.tar-2.gz");

    let long_name = format!("{}.png", "é".repeat(124));
    assert_eq!(sanitize_filename(&long_name).expect("long"), long_name);
    used.insert(long_name.clone());
    let renamed = unique_filename(&long_name, &used);
    assert!(renamed.ends_with("-2.png"));
    assert!(renamed.chars().count() <= 128);
    assert_eq!(sanitize_filename(&renamed).expect("roundtrip"), renamed);
}

#[tokio::test]
async fn extracts_pdf_markdown_yaml_and_zip_with_xberg() {
    let dir = PathBuf::from(format!("/tmp/opencode/sun-xberg-{}", new_id()));
    tokio::fs::create_dir_all(&dir).await.expect("mkdir");

    let md_path = dir.join("guide.md");
    tokio::fs::write(&md_path, "# Ops Guide\nDeploy fast.")
        .await
        .expect("write md");
    assert!(
        extract_document_text(&md_path)
            .await
            .expect("extract md")
            .contains("Deploy fast")
    );

    let yml_path = dir.join("service.yml");
    tokio::fs::write(&yml_path, "replicas: 3\nregion: eu-west\n")
        .await
        .expect("write yml");
    assert!(
        extract_document_text(&yml_path)
            .await
            .expect("extract yml")
            .contains("eu-west")
    );

    let pdf_path = dir.join("runbook.pdf");
    tokio::fs::write(&pdf_path, minimal_pdf("Kernel tuning verified"))
        .await
        .expect("write pdf");
    assert!(
        extract_document_text(&pdf_path)
            .await
            .expect("extract pdf")
            .contains("Kernel tuning verified")
    );

    let zip_path = dir.join("bundle.zip");
    tokio::fs::write(
        &zip_path,
        minimal_stored_zip("notes.txt", b"Archive secret payload"),
    )
    .await
    .expect("write zip");
    let zip_txt = extract_document_text(&zip_path).await.expect("extract zip");
    assert!(zip_txt.contains("notes.txt"));
    assert!(zip_txt.contains("Archive secret payload"));

    let _ = tokio::fs::remove_dir_all(&dir).await;
}
