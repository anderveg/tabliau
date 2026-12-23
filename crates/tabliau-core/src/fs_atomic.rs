use std::fs::{self, File};
use std::io::Write;
use std::path::{Component, Path, PathBuf};

use crate::error::{Result, TabliauError};
use crate::model::new_ulid;

/// Écrit `bytes` dans `path` de manière atomique (fichier temporaire frère + `sync_all` + `rename`).
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| TabliauError::InvalidPath(path.display().to_string()))?;
    fs::create_dir_all(parent)?;

    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| TabliauError::InvalidPath(path.display().to_string()))?;

    let tmp_name = format!(".{file_name}.tabliau.tmp.{}", new_ulid());
    let tmp_path = parent.join(tmp_name);

    let write_res = (|| -> Result<()> {
        let mut file = File::create(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err.into());
    }

    #[cfg(unix)]
    if let Ok(dir) = File::open(parent) {
        let _ = dir.sync_all();
    }

    Ok(())
}

/// Écrit `bytes` dans `path` sans `fsync` si le contenu a changé (chemin rapide pour l'autosave).
pub fn write_atomic_fast(path: &Path, bytes: &[u8]) -> Result<bool> {
    if let Ok(existing) = fs::read(path) {
        if existing == bytes {
            return Ok(false);
        }
    }
    let parent = path
        .parent()
        .ok_or_else(|| TabliauError::InvalidPath(path.display().to_string()))?;
    fs::create_dir_all(parent)?;

    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| TabliauError::InvalidPath(path.display().to_string()))?;

    let tmp_name = format!(".{file_name}.tabliau.tmp.{}", new_ulid());
    let tmp_path = parent.join(tmp_name);

    let write_res = (|| -> Result<()> {
        let mut file = File::create(&tmp_path)?;
        file.write_all(bytes)?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err.into());
    }

    Ok(true)
}

/// Encode des octets en hexadécimal minuscule en une seule allocation.
pub fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Convertit un titre en slug kebab-case propre pour les noms de dossiers sur disque.
pub fn slugify(title: &str) -> String {
    let mut out = String::with_capacity(title.len());
    let mut last_dash = true;

    for ch in title.chars() {
        let mapped = match ch {
            'à' | 'á' | 'â' | 'ä' | 'ã' | 'å' | 'À' | 'Á' | 'Â' | 'Ä' | 'Ã' | 'Å' => "a",
            'ç' | 'Ç' => "c",
            'è' | 'é' | 'ê' | 'ë' | 'È' | 'É' | 'Ê' | 'Ë' => "e",
            'ì' | 'í' | 'î' | 'ï' | 'Ì' | 'Í' | 'Î' | 'Ï' => "i",
            'ñ' | 'Ñ' => "n",
            'ò' | 'ó' | 'ô' | 'ö' | 'õ' | 'Ò' | 'Ó' | 'Ô' | 'Ö' | 'Õ' => "o",
            'ù' | 'ú' | 'û' | 'ü' | 'Ù' | 'Ú' | 'Û' | 'Ü' => "u",
            'ý' | 'ÿ' | 'Ý' | 'Ÿ' => "y",
            'œ' | 'Œ' => "oe",
            'æ' | 'Æ' => "ae",
            c if c.is_ascii_alphanumeric() => {
                out.push(c.to_ascii_lowercase());
                last_dash = false;
                continue;
            }
            _ => {
                if !last_dash {
                    out.push('-');
                    last_dash = true;
                }
                continue;
            }
        };
        out.push_str(mapped);
        last_dash = false;
    }

    while out.ends_with('-') {
        out.pop();
    }

    if out.len() > 80 {
        out.truncate(80);
        while out.ends_with('-') {
            out.pop();
        }
    }

    if out.is_empty() {
        return "sans-titre".to_string();
    }

    if matches!(
        out.as_str(),
        "con"
            | "prn"
            | "aux"
            | "nul"
            | "com1"
            | "com2"
            | "com3"
            | "com4"
            | "com5"
            | "com6"
            | "com7"
            | "com8"
            | "com9"
            | "lpt1"
            | "lpt2"
            | "lpt3"
            | "lpt4"
            | "lpt5"
            | "lpt6"
            | "lpt7"
            | "lpt8"
            | "lpt9"
    ) {
        out.push_str("-node");
    }

    out
}

fn verify_no_symlink_escape(root: &Path, candidate: &Path, raw_rel: &str) -> Result<()> {
    if !root.exists() {
        return Ok(());
    }
    let root_canon = fs::canonicalize(root)?;
    let mut probe = candidate.to_path_buf();
    while !probe.exists() {
        if let Some(parent) = probe.parent() {
            probe = parent.to_path_buf();
        } else {
            return Err(TabliauError::InvalidPath(raw_rel.to_string()));
        }
    }
    let probe_canon = fs::canonicalize(&probe)?;
    if !probe_canon.starts_with(&root_canon) {
        return Err(TabliauError::InvalidPath(raw_rel.to_string()));
    }
    Ok(())
}

/// Résout un chemin relatif sous `root` en rejetant tout chemin absolu, composant `..` ou évasion par symlink.
pub fn resolve_safe_rel_path(root: &Path, rel: &str) -> Result<PathBuf> {
    let rel_path = Path::new(rel);
    if rel_path.is_absolute() {
        return Err(TabliauError::InvalidPath(rel.to_string()));
    }

    let mut clean = PathBuf::new();
    for comp in rel_path.components() {
        match comp {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(TabliauError::InvalidPath(rel.to_string()));
            }
        }
    }

    let resolved = root.join(clean);
    verify_no_symlink_escape(root, &resolved, rel)?;
    Ok(resolved)
}

/// Résout un chemin de nœud sous `root` en rejetant les chemins vides, cachés (`.tabliau`, `.git`), `..` ou symlinks sortants.
pub fn resolve_safe_node_path(root: &Path, rel: &str) -> Result<PathBuf> {
    let trimmed = rel.trim();
    if trimmed.is_empty() {
        return Err(TabliauError::InvalidPath(rel.to_string()));
    }
    let rel_path = Path::new(trimmed);
    if rel_path.is_absolute() {
        return Err(TabliauError::InvalidPath(rel.to_string()));
    }

    let mut clean = PathBuf::new();
    for comp in rel_path.components() {
        match comp {
            Component::Normal(part) => {
                let s = part.to_string_lossy();
                if s.is_empty() || s.starts_with('.') {
                    return Err(TabliauError::InvalidPath(rel.to_string()));
                }
                clean.push(part);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(TabliauError::InvalidPath(rel.to_string()));
            }
        }
    }

    if clean.as_os_str().is_empty() {
        return Err(TabliauError::InvalidPath(rel.to_string()));
    }

    let resolved = root.join(clean);
    verify_no_symlink_escape(root, &resolved, rel)?;
    Ok(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn write_atomic_creates_and_overwrites_cleanly() {
        let dir = tempdir().unwrap();
        let target = dir.path().join("nested").join("file.txt");

        write_atomic(&target, b"premiere version").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"premiere version");

        write_atomic(&target, b"seconde version").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"seconde version");

        let entries: Vec<_> = fs::read_dir(target.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec!["file.txt"]);
    }

    #[test]
    fn slugify_handles_french_accents_and_fallback() {
        assert_eq!(
            slugify("Architecture Tabliau — Étude n°1 !"),
            "architecture-tabliau-etude-n-1"
        );
        assert_eq!(slugify("Cœur & Æther"), "coeur-aether");
        assert_eq!(slugify("   ---   "), "sans-titre");
        assert_eq!(slugify("CON"), "con-node");
        assert_eq!(slugify(&"a".repeat(120)).len(), 80);
    }

    #[test]
    fn resolve_safe_rel_path_rejects_traversal_and_absolute() {
        let root = Path::new("/tmp/vault");
        assert_eq!(
            resolve_safe_rel_path(root, "carnet/section/page").unwrap(),
            PathBuf::from("/tmp/vault/carnet/section/page")
        );
        assert!(resolve_safe_rel_path(root, "../etc/passwd").is_err());
        assert!(resolve_safe_rel_path(root, "carnet/../../secret").is_err());
        assert!(resolve_safe_rel_path(root, "/etc/passwd").is_err());
    }

    #[test]
    fn resolve_safe_node_path_rejects_empty_and_hidden() {
        let root = tempdir().unwrap();
        assert!(resolve_safe_node_path(root.path(), "").is_err());
        assert!(resolve_safe_node_path(root.path(), ".").is_err());
        assert!(resolve_safe_node_path(root.path(), ".tabliau").is_err());
        assert!(resolve_safe_node_path(root.path(), ".tabliau/vault.toml").is_err());
        assert!(resolve_safe_node_path(root.path(), "carnet/.hidden").is_err());
        assert!(resolve_safe_node_path(root.path(), "carnet/page").is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn resolve_safe_node_path_rejects_symlink_escape() {
        let root = tempdir().unwrap();
        let outside = tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), root.path().join("escape")).unwrap();
        assert!(resolve_safe_node_path(root.path(), "escape/secret").is_err());
    }
}
