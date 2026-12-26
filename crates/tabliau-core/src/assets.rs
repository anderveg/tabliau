use std::fs;
use std::path::Path;

use sha2::{Digest, Sha256};

use crate::error::Result;
use crate::fs_atomic::write_atomic;

/// Retourne les 12 premiers caractères hexadécimaux du SHA-256 de `bytes`.
pub fn sha256_prefix12(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    crate::fs_atomic::encode_hex(&digest[..6])
}

/// Nettoie une extension de fichier (liste blanche média sûre, repli `"bin"`).
pub fn sanitize_ext(ext: &str) -> String {
    let cleaned: String = ext
        .trim_start_matches('.')
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(10)
        .map(|c| c.to_ascii_lowercase())
        .collect();

    match cleaned.as_str() {
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "ico" | "avif" | "mp4" | "webm" | "ogv"
        | "ogg" | "pdf" => cleaned,
        _ => "bin".to_string(),
    }
}

/// Vérifie que les *magic bytes* du contenu correspondent à l'extension média normalisée.
pub fn validate_asset_magic(ext: &str, bytes: &[u8]) -> bool {
    match ext {
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "ico" | "avif" => {
            crate::media::detect_image_magic(bytes).is_some_and(|detected| match ext {
                "jpg" | "jpeg" => detected == "jpg",
                other => detected == other,
            })
        }
        "pdf" => bytes.starts_with(b"%PDF-"),
        "mp4" => bytes.len() >= 12 && &bytes[4..8] == b"ftyp",
        "webm" => bytes.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]),
        "ogg" | "ogv" => bytes.starts_with(b"OggS"),
        "bin" => true,
        _ => false,
    }
}

fn sanitize_prefix(prefix: &str) -> Option<String> {
    let cleaned: String = prefix
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(16)
        .map(|c| c.to_ascii_lowercase())
        .collect();

    let trimmed = cleaned.trim_matches('_').to_string();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

/// Stocke un asset dédupliqué dans `<page_dir>/assets/` et retourne son chemin relatif (`assets/<nom>`).
pub fn store_asset(
    page_dir: &Path,
    bytes: &[u8],
    ext: &str,
    prefix: Option<&str>,
) -> Result<String> {
    let assets_dir = page_dir.join("assets");
    fs::create_dir_all(&assets_dir)?;

    let hash = sha256_prefix12(bytes);
    let ext = sanitize_ext(ext);
    let file_name = match prefix.and_then(sanitize_prefix) {
        Some(p) => format!("{p}_{hash}.{ext}"),
        None => format!("{hash}.{ext}"),
    };

    let target = assets_dir.join(&file_name);
    if !target.exists() {
        write_atomic(&target, bytes)?;
    }

    Ok(format!("assets/{file_name}"))
}

/// Stocke un asset déjà écrit dans un fichier temporaire sans le recharger en mémoire.
pub fn store_asset_from_file(
    page_dir: &Path,
    tmp_file: &Path,
    sha256_hex: &str,
    ext: &str,
    prefix: Option<&str>,
) -> Result<String> {
    let assets_dir = page_dir.join("assets");
    fs::create_dir_all(&assets_dir)?;

    let hash_prefix = &sha256_hex[..sha256_hex.len().min(12)];
    let ext = sanitize_ext(ext);
    let file_name = match prefix.and_then(sanitize_prefix) {
        Some(p) => format!("{p}_{hash_prefix}.{ext}"),
        None => format!("{hash_prefix}.{ext}"),
    };

    let target = assets_dir.join(&file_name);
    if target.exists() {
        let _ = fs::remove_file(tmp_file);
        return Ok(format!("assets/{file_name}"));
    }

    if fs::rename(tmp_file, &target).is_err() {
        let tmp_copy = assets_dir.join(format!(".{file_name}.tmp.{}", crate::model::new_ulid()));
        if let Err(err) = fs::copy(tmp_file, &tmp_copy) {
            let _ = fs::remove_file(&tmp_copy);
            let _ = fs::remove_file(tmp_file);
            return Err(err.into());
        }
        if let Err(err) = fs::rename(&tmp_copy, &target) {
            let _ = fs::remove_file(&tmp_copy);
            let _ = fs::remove_file(tmp_file);
            return Err(err.into());
        }
        let _ = fs::remove_file(tmp_file);
    }

    #[cfg(unix)]
    if let Ok(dir) = fs::File::open(&assets_dir) {
        let _ = dir.sync_all();
    }

    Ok(format!("assets/{file_name}"))
}

/// Détermine le type MIME d'un asset à partir de son extension.
pub fn mime_for_asset(asset: &str) -> &'static str {
    let lower = asset.to_ascii_lowercase();
    if lower.ends_with(".png") {
        "image/png"
    } else if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        "image/jpeg"
    } else if lower.ends_with(".webp") {
        "image/webp"
    } else if lower.ends_with(".gif") {
        "image/gif"
    } else if lower.ends_with(".avif") {
        "image/avif"
    } else if lower.ends_with(".ico") {
        "image/x-icon"
    } else if lower.ends_with(".mp4") {
        "video/mp4"
    } else if lower.ends_with(".webm") {
        "video/webm"
    } else if lower.ends_with(".ogv") || lower.ends_with(".ogg") {
        "video/ogg"
    } else if lower.ends_with(".pdf") {
        "application/pdf"
    } else {
        "application/octet-stream"
    }
}

/// Liste les chemins relatifs (`assets/<nom>`) présents dans `<page_dir>/assets/`.
pub fn list_assets(page_dir: &Path) -> Result<Vec<String>> {
    let assets_dir = page_dir.join("assets");
    if !assets_dir.exists() {
        return Ok(Vec::new());
    }

    let mut items = Vec::new();
    for entry in fs::read_dir(&assets_dir)? {
        let entry = entry?;
        if entry.file_type()?.is_file() {
            if let Some(name) = entry.file_name().to_str() {
                if !name.starts_with('.') {
                    items.push(format!("assets/{name}"));
                }
            }
        }
    }
    items.sort();
    Ok(items)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn store_asset_deduplicates_and_supports_prefixes() {
        let dir = tempdir().unwrap();
        let data = b"image-binaire-exemple";

        let rel1 = store_asset(dir.path(), data, ".PNG", None).unwrap();
        let rel2 = store_asset(dir.path(), data, "png", None).unwrap();
        assert_eq!(rel1, rel2);
        assert!(rel1.starts_with("assets/"));
        assert!(rel1.ends_with(".png"));
        // "assets/" (7) + 12 hex + "." (1) + "png" (3) = 23
        assert_eq!(rel1.len(), 23);

        let thumb = store_asset(dir.path(), data, "jpg", Some("thumb")).unwrap();
        assert!(thumb.starts_with("assets/thumb_"));
        assert!(thumb.ends_with(".jpg"));

        let listed = list_assets(dir.path()).unwrap();
        assert_eq!(listed.len(), 2);
    }

    #[test]
    fn sanitize_ext_falls_back_to_bin() {
        assert_eq!(sanitize_ext("..."), "bin");
        assert_eq!(sanitize_ext("svg"), "bin");
        assert_eq!(sanitize_ext("html"), "bin");
        assert_eq!(sanitize_ext(".WebP"), "webp");
        assert_eq!(sanitize_ext(".PDF"), "pdf");
        assert_eq!(mime_for_asset("assets/a.pdf"), "application/pdf");
    }

    #[test]
    fn validate_asset_magic_checks_headers() {
        assert!(validate_asset_magic(
            "png",
            &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]
        ));
        assert!(!validate_asset_magic("png", b"<svg onload=alert(1)>"));
        assert!(validate_asset_magic("jpg", &[0xFF, 0xD8, 0xFF, 0xE0]));
        assert!(validate_asset_magic("jpeg", &[0xFF, 0xD8, 0xFF, 0xE1]));
        assert!(validate_asset_magic("pdf", b"%PDF-1.7\n"));
        assert!(!validate_asset_magic("pdf", b"not a pdf"));
        assert!(validate_asset_magic("mp4", b"\x00\x00\x00\x18ftypmp42"));
        assert!(validate_asset_magic("webm", &[0x1A, 0x45, 0xDF, 0xA3, 0x9F]));
        assert!(validate_asset_magic("ogg", b"OggS\x00\x02"));
        assert!(validate_asset_magic("ogv", b"OggS\x00\x02"));
        assert!(validate_asset_magic("bin", b"arbitrary"));
    }
}
