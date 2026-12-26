use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read, Seek};
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use zip::ZipArchive;

use crate::error::{Result, TabliauError};
use crate::export::verify_dest_outside_vault;
use crate::fs_atomic::slugify;
use crate::model::NodeMeta;
use crate::vault::Vault;

pub const MAX_IMPORT_BYTES: u64 = 512 * 1024 * 1024;
pub const MAX_IMPORT_FILES: usize = 50_000;

/// Résumé d'une opération d'import de sauvegarde locale.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ImportReport {
    pub notebooks_imported: usize,
    pub files_imported: usize,
    pub total_bytes: u64,
    pub imported_paths: Vec<String>,
}

/// Crée de manière atomique un dossier racine disponible sous `vault_root` sans écraser d'existant.
fn create_unique_import_root(vault_root: &Path, desired: &str) -> Result<String> {
    let base = slugify(desired);
    match fs::create_dir(vault_root.join(&base)) {
        Ok(()) => return Ok(base),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.into()),
    }
    let first = format!("{base}-import");
    match fs::create_dir(vault_root.join(&first)) {
        Ok(()) => return Ok(first),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.into()),
    }
    let mut n = 2usize;
    loop {
        let numbered = format!("{base}-import-{n}");
        match fs::create_dir(vault_root.join(&numbered)) {
            Ok(()) => return Ok(numbered),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                n += 1;
            }
            Err(e) => return Err(e.into()),
        }
    }
}

fn clean_relative_components(path: &Path) -> Option<Vec<String>> {
    let mut parts = Vec::new();
    for comp in path.components() {
        match comp {
            Component::Normal(p) => {
                let s = p.to_string_lossy();
                if s.is_empty() {
                    continue;
                }
                parts.push(s.into_owned());
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(parts)
}

fn is_ignored_archive_parts(parts: &[String]) -> bool {
    if parts.is_empty() {
        return true;
    }
    if parts.first().is_some_and(|p| p == "__MACOSX") {
        return true;
    }
    parts.iter().any(|p| p.starts_with('.'))
}

fn rollback_created_roots(vault_root: &Path, created_roots: &[String]) {
    for root in created_roots {
        let _ = fs::remove_dir_all(vault_root.join(root));
    }
}

fn sanitize_imported_node_toml(raw: &[u8]) -> Option<Vec<u8>> {
    let text = std::str::from_utf8(raw).ok()?;
    let mut meta: NodeMeta = toml::from_str(text).ok()?;
    meta.owner = None;
    meta.shared_with.clear();
    meta.sync = None;
    toml::to_string_pretty(&meta).ok().map(String::into_bytes)
}

/// Importe une sauvegarde depuis un lecteur ZIP en protégeant contre Zip-Slip, symlinks et zip-bombs.
pub fn import_from_zip_reader<R: Read + Seek>(vault: &Vault, reader: R) -> Result<ImportReport> {
    let mut archive = ZipArchive::new(reader)
        .map_err(|e| TabliauError::InvalidFormat(format!("archive ZIP invalide : {e}")))?;

    if archive.len() > MAX_IMPORT_FILES.saturating_add(4096) {
        return Err(TabliauError::InvalidFormat(format!(
            "l'archive dépasse la limite de {MAX_IMPORT_FILES} entrées"
        )));
    }

    struct PlannedEntry {
        index: usize,
        is_dir: bool,
        orig_root: String,
        sub_parts: Vec<String>,
    }

    let mut planned = Vec::new();
    let mut ordered_roots: Vec<String> = Vec::new();
    let mut seen_roots: HashSet<String> = HashSet::new();

    for i in 0..archive.len() {
        let entry = archive
            .by_index(i)
            .map_err(|e| TabliauError::InvalidFormat(format!("entrée ZIP illisible : {e}")))?;

        let Some(enclosed) = entry.enclosed_name() else {
            return Err(TabliauError::InvalidPath(entry.name().to_string()));
        };

        let Some(parts) = clean_relative_components(&enclosed) else {
            return Err(TabliauError::InvalidPath(entry.name().to_string()));
        };

        if is_ignored_archive_parts(&parts) {
            continue;
        }

        if let Some(mode) = entry.unix_mode() {
            if (mode & 0o170000) == 0o120000 {
                continue;
            }
        }

        let is_dir = entry.is_dir();
        if is_dir && parts.is_empty() {
            continue;
        }

        let (orig_root, sub_parts) = if parts.len() == 1 && !is_dir {
            ("import".to_string(), parts)
        } else {
            (parts[0].clone(), parts[1..].to_vec())
        };

        if seen_roots.insert(orig_root.clone()) {
            ordered_roots.push(orig_root.clone());
        }

        planned.push(PlannedEntry {
            index: i,
            is_dir,
            orig_root,
            sub_parts,
        });
    }

    if planned.is_empty() {
        return Err(TabliauError::InvalidFormat(
            "l'archive ne contient aucun carnet valide".to_string(),
        ));
    }

    let mut root_map: HashMap<String, String> = HashMap::with_capacity(ordered_roots.len());
    let mut created_roots: Vec<String> = Vec::with_capacity(ordered_roots.len());

    // Réserver chaque racine atomiquement sur disque avant extraction (anti-TOCTOU).
    for orig in ordered_roots {
        let mapped = match create_unique_import_root(vault.root(), &orig) {
            Ok(m) => m,
            Err(err) => {
                rollback_created_roots(vault.root(), &created_roots);
                return Err(err);
            }
        };
        created_roots.push(mapped.clone());
        root_map.insert(orig, mapped);
    }

    let mut files_imported = 0usize;
    let mut total_bytes = 0u64;

    let extract_res: Result<()> = (|| {
        for item in planned {
            let mapped_root = root_map
                .get(&item.orig_root)
                .ok_or_else(|| TabliauError::InvalidFormat("racine d'import manquante".to_string()))?;

            let mut target = vault.root().join(mapped_root);
            for part in &item.sub_parts {
                target.push(part);
            }

            if item.is_dir {
                fs::create_dir_all(&target)?;
                continue;
            }

            if files_imported >= MAX_IMPORT_FILES {
                return Err(TabliauError::InvalidFormat(format!(
                    "l'import dépasse la limite de {MAX_IMPORT_FILES} fichiers"
                )));
            }

            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }

            let entry = archive
                .by_index(item.index)
                .map_err(|e| TabliauError::InvalidFormat(format!("entrée ZIP illisible : {e}")))?;
            let remaining = MAX_IMPORT_BYTES.saturating_sub(total_bytes);
            let mut limited = entry.take(remaining.saturating_add(1));
            let is_node_toml = item.sub_parts.last().is_some_and(|p| p == "_node.toml");
            let copied = if is_node_toml {
                let mut raw = Vec::new();
                let n = limited.read_to_end(&mut raw)? as u64;
                if n > remaining {
                    return Err(TabliauError::InvalidFormat(
                        "l'import dépasse la taille maximale autorisée (512 Mo)".to_string(),
                    ));
                }
                if let Some(clean) = sanitize_imported_node_toml(&raw) {
                    fs::write(&target, clean)?;
                }
                n
            } else {
                let mut out = File::create(&target)?;
                let n = io::copy(&mut limited, &mut out)?;
                if n > remaining {
                    return Err(TabliauError::InvalidFormat(
                        "l'import dépasse la taille maximale autorisée (512 Mo)".to_string(),
                    ));
                }
                n
            };
            total_bytes = total_bytes.saturating_add(copied);
            files_imported += 1;
        }
        Ok(())
    })();

    if let Err(err) = extract_res {
        rollback_created_roots(vault.root(), &created_roots);
        return Err(err);
    }

    let mut imported_paths = created_roots;
    imported_paths.sort();

    Ok(ImportReport {
        notebooks_imported: imported_paths.len(),
        files_imported,
        total_bytes,
        imported_paths,
    })
}

/// Importe une sauvegarde depuis un fichier ZIP sur disque.
pub fn import_from_zip_file(vault: &Vault, src_zip: &Path) -> Result<ImportReport> {
    if !src_zip.is_file() {
        return Err(TabliauError::NotFound(src_zip.display().to_string()));
    }
    let file = File::open(src_zip)?;
    import_from_zip_reader(vault, file)
}

fn copy_dir_recursive(
    src_dir: &Path,
    dest_dir: &Path,
    files_imported: &mut usize,
    total_bytes: &mut u64,
) -> Result<()> {
    fs::create_dir_all(dest_dir)?;

    let mut entries = Vec::new();
    for entry in fs::read_dir(src_dir)? {
        entries.push(entry?);
    }
    entries.sort_by_key(|e| e.file_name());

    for entry in entries {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let ft = entry.file_type()?;
        if ft.is_symlink() {
            continue;
        }
        let src_path = entry.path();
        let dest_path = dest_dir.join(&name);

        if ft.is_dir() {
            copy_dir_recursive(&src_path, &dest_path, files_imported, total_bytes)?;
        } else if ft.is_file() {
            if *files_imported >= MAX_IMPORT_FILES {
                return Err(TabliauError::InvalidFormat(format!(
                    "l'import dépasse la limite de {MAX_IMPORT_FILES} fichiers"
                )));
            }
            let size = entry.metadata()?.len();
            let next_total = total_bytes.saturating_add(size);
            if next_total > MAX_IMPORT_BYTES {
                return Err(TabliauError::InvalidFormat(
                    "l'import dépasse la taille maximale autorisée (512 Mo)".to_string(),
                ));
            }
            if name == "_node.toml" {
                let raw = fs::read(&src_path)?;
                if let Some(clean) = sanitize_imported_node_toml(&raw) {
                    fs::write(&dest_path, clean)?;
                }
            } else {
                fs::copy(&src_path, &dest_path)?;
            }
            *total_bytes = next_total;
            *files_imported += 1;
        }
    }

    Ok(())
}

fn dir_looks_like_single_notebook(src_dir: &Path) -> Result<bool> {
    if src_dir.join("_node.toml").is_file() || src_dir.join("index.md").is_file() {
        return Ok(true);
    }
    let mut has_direct_page_child = false;
    let mut has_container_child = false;

    for entry in fs::read_dir(src_dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let ft = entry.file_type()?;
        if ft.is_symlink() || !ft.is_dir() {
            continue;
        }
        let child = entry.path();
        if child.join("index.md").is_file() {
            has_direct_page_child = true;
        } else {
            has_container_child = true;
        }
    }

    Ok(has_direct_page_child && !has_container_child)
}

/// Importe un ou plusieurs carnets depuis un dossier local hors du coffre.
pub fn import_from_dir(vault: &Vault, src_dir: &Path) -> Result<ImportReport> {
    if !src_dir.is_dir() {
        return Err(TabliauError::NotFound(src_dir.display().to_string()));
    }
    verify_dest_outside_vault(vault, src_dir)?;

    let mut sources: BTreeMap<String, PathBuf> = BTreeMap::new();
    if dir_looks_like_single_notebook(src_dir)? {
        let name = src_dir
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|s| !s.is_empty() && !s.starts_with('.'))
            .unwrap_or("import")
            .to_string();
        sources.insert(name, src_dir.to_path_buf());
    } else {
        for entry in fs::read_dir(src_dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || name == "__MACOSX" {
                continue;
            }
            let ft = entry.file_type()?;
            if ft.is_symlink() || !ft.is_dir() {
                continue;
            }
            sources.insert(name, entry.path());
        }
    }

    if sources.is_empty() {
        return Err(TabliauError::InvalidFormat(
            "le dossier sélectionné ne contient aucun carnet valide".to_string(),
        ));
    }

    let mut created_roots = Vec::with_capacity(sources.len());
    let mut files_imported = 0usize;
    let mut total_bytes = 0u64;

    for (orig_name, src_path) in sources {
        let mapped = match create_unique_import_root(vault.root(), &orig_name) {
            Ok(m) => m,
            Err(err) => {
                rollback_created_roots(vault.root(), &created_roots);
                return Err(err);
            }
        };
        let dest_path = vault.root().join(&mapped);
        created_roots.push(mapped.clone());
        if let Err(err) =
            copy_dir_recursive(&src_path, &dest_path, &mut files_imported, &mut total_bytes)
        {
            rollback_created_roots(vault.root(), &created_roots);
            return Err(err);
        }
    }

    created_roots.sort();
    Ok(ImportReport {
        notebooks_imported: created_roots.len(),
        files_imported,
        total_bytes,
        imported_paths: created_roots,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export::{export_to_dir, export_to_zip_file};
    use crate::model::{BlockKind, CanvasBlock, PageDoc};
    use std::io::{Cursor, Write};
    use tempfile::tempdir;
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    fn create_source_vault() -> (tempfile::TempDir, Vault) {
        let dir = tempdir().unwrap();
        let vault = Vault::open_or_init(dir.path()).unwrap();
        vault.create_container(None, "Travail").unwrap();
        vault.create_container(None, "Perso").unwrap();

        let created = vault.create_page("travail", "Architecture").unwrap();
        let mut doc: PageDoc = created.doc;
        doc.canvas.blocks.insert(
            "b1".to_string(),
            CanvasBlock {
                x: 0.0,
                y: 0.0,
                w: 320.0,
                h: None,
                z: 1,
                kind: BlockKind::Text { bg: None },
            },
        );
        doc.markdown_blocks
            .insert("b1".to_string(), "Notes importées".to_string());
        vault.save_page(&created.rel_path, &mut doc).unwrap();
        vault
            .store_page_asset(&created.rel_path, b"PNGDATA", "png", None)
            .unwrap();

        vault.create_page("perso", "Journal").unwrap();
        (dir, vault)
    }

    #[test]
    fn round_trip_zip_export_then_import_and_collision_renaming() {
        let (_src_dir, src_vault) = create_source_vault();
        let export_dir = tempdir().unwrap();
        let zip_path = export_dir.path().join("backup.zip");
        export_to_zip_file(&src_vault, &["travail".to_string()], &zip_path).unwrap();

        let dst_dir = tempdir().unwrap();
        let dst_vault = Vault::open_or_init(dst_dir.path()).unwrap();

        let rep1 = import_from_zip_file(&dst_vault, &zip_path).unwrap();
        assert_eq!(rep1.notebooks_imported, 1);
        assert_eq!(rep1.imported_paths, vec!["travail"]);
        assert!(dst_vault
            .root()
            .join("travail/architecture/index.md")
            .is_file());
        assert!(dst_vault
            .root()
            .join("travail/architecture/canvas.json")
            .is_file());

        let loaded = dst_vault.load_page("travail/architecture").unwrap();
        assert_eq!(
            loaded.markdown_blocks.get("b1").map(String::as_str),
            Some("Notes importées")
        );

        // Second import -> collision résolue sans écrasement
        let rep2 = import_from_zip_file(&dst_vault, &zip_path).unwrap();
        assert_eq!(rep2.imported_paths, vec!["travail-import"]);

        let rep3 = import_from_zip_file(&dst_vault, &zip_path).unwrap();
        assert_eq!(rep3.imported_paths, vec!["travail-import-2"]);
    }

    #[test]
    fn round_trip_dir_export_then_import_multi_and_single_notebook() {
        let (_src_dir, src_vault) = create_source_vault();
        let backup_dir = tempdir().unwrap();
        export_to_dir(
            &src_vault,
            &["travail".to_string(), "perso".to_string()],
            backup_dir.path(),
        )
        .unwrap();

        let dst_dir = tempdir().unwrap();
        let dst_vault = Vault::open_or_init(dst_dir.path()).unwrap();

        // Cas dossier parent contenant plusieurs carnets
        let rep_multi = import_from_dir(&dst_vault, backup_dir.path()).unwrap();
        assert_eq!(rep_multi.notebooks_imported, 2);
        assert_eq!(rep_multi.imported_paths, vec!["perso", "travail"]);

        // Cas sélection directe du dossier d'un carnet unique
        let rep_single = import_from_dir(&dst_vault, &backup_dir.path().join("travail")).unwrap();
        assert_eq!(rep_single.notebooks_imported, 1);
        assert_eq!(rep_single.imported_paths, vec!["travail-import"]);

        // Rejette une source à l'intérieur du coffre
        assert!(import_from_dir(&dst_vault, &dst_vault.root().join("travail")).is_err());
    }

    #[test]
    fn import_zip_rejects_zip_slip_and_ignores_hidden_and_symlinks() {
        let dst_dir = tempdir().unwrap();
        let dst_vault = Vault::open_or_init(dst_dir.path()).unwrap();

        // Zip-slip
        let mut slip_buf = Cursor::new(Vec::new());
        {
            let mut zw = ZipWriter::new(&mut slip_buf);
            let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
            zw.start_file("../evil.txt", opts).unwrap();
            zw.write_all(b"evil").unwrap();
            zw.finish().unwrap();
        }
        slip_buf.set_position(0);
        assert!(import_from_zip_reader(&dst_vault, slip_buf).is_err());

        // Archive valide avec __MACOSX, .tabliau et symlink
        let mut mixed_buf = Cursor::new(Vec::new());
        {
            let mut zw = ZipWriter::new(&mut mixed_buf);
            let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
            zw.start_file("__MACOSX/._foo", opts).unwrap();
            zw.write_all(b"junk").unwrap();
            zw.start_file(".tabliau/vault.toml", opts).unwrap();
            zw.write_all(b"secret").unwrap();
            zw.start_file("mon-carnet/page/index.md", opts).unwrap();
            zw.write_all(b"# Titre\n").unwrap();

            zw.add_symlink("mon-carnet/leak", "/etc/passwd", opts)
                .unwrap();
            zw.finish().unwrap();
        }
        mixed_buf.set_position(0);
        let rep = import_from_zip_reader(&dst_vault, mixed_buf).unwrap();
        assert_eq!(rep.imported_paths, vec!["mon-carnet"]);
        assert_eq!(rep.files_imported, 1);
        assert!(!dst_vault.root().join("__MACOSX").exists());
        assert!(!dst_vault.root().join("mon-carnet/leak").exists());
    }
}
