use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Seek, Write};
use std::path::{Component, Path, PathBuf};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::error::{Result, TabliauError};
use crate::fs_atomic::{resolve_safe_node_path, slugify};
use crate::model::{new_ulid, NodeMeta};
use crate::vault::Vault;

pub const MAX_EXPORT_BYTES: u64 = 512 * 1024 * 1024;
pub const MAX_EXPORT_FILES: usize = 50_000;

/// Résumé d'une opération d'export de carnets.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExportReport {
    pub nodes_exported: usize,
    pub files_exported: usize,
    pub total_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destination: Option<String>,
}

struct CollectedEntries {
    nodes_count: usize,
    dirs: Vec<String>,
    files: Vec<(String, PathBuf, u64)>,
    total_bytes: u64,
}

fn normalize_rel_forward(rel: &str) -> String {
    Path::new(rel)
        .components()
        .filter_map(|c| match c {
            Component::Normal(p) => Some(p.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// Normalise, valide et déduplique les chemins de nœuds à exporter (sans doublon ni descendant redondant).
pub fn normalize_export_paths(vault: &Vault, rel_paths: &[String]) -> Result<Vec<(String, PathBuf)>> {
    if rel_paths.is_empty() {
        return Err(TabliauError::InvalidFormat(
            "aucun carnet ou dossier sélectionné pour l'export".to_string(),
        ));
    }

    let mut resolved = Vec::with_capacity(rel_paths.len());
    for raw in rel_paths {
        let disk = resolve_safe_node_path(vault.root(), raw)?;
        if !disk.is_dir() {
            return Err(TabliauError::NotFound(raw.clone()));
        }
        let norm = normalize_rel_forward(raw);
        if norm.is_empty() {
            return Err(TabliauError::InvalidPath(raw.clone()));
        }
        resolved.push((norm, disk));
    }

    resolved.sort_by(|a, b| a.0.len().cmp(&b.0.len()).then_with(|| a.0.cmp(&b.0)));

    let mut out: Vec<(String, PathBuf)> = Vec::with_capacity(resolved.len());
    let mut seen: HashSet<String> = HashSet::new();

    for (norm, disk) in resolved {
        if seen.contains(&norm) {
            continue;
        }
        let has_ancestor = out
            .iter()
            .any(|(parent, _)| norm.starts_with(&format!("{parent}/")));
        if has_ancestor {
            continue;
        }
        seen.insert(norm.clone());
        out.push((norm, disk));
    }

    Ok(out)
}

fn sanitize_node_meta_bytes(raw: &[u8]) -> Option<Vec<u8>> {
    let text = std::str::from_utf8(raw).ok()?;
    let mut meta: NodeMeta = toml::from_str(text).ok()?;
    meta.owner = None;
    meta.shared_with.clear();
    meta.sync = None;
    toml::to_string_pretty(&meta).ok().map(String::into_bytes)
}

fn copy_sanitized_node_toml(src: &Path, dst: &Path) -> Result<()> {
    let raw = fs::read(src)?;
    if let Some(clean) = sanitize_node_meta_bytes(&raw) {
        fs::write(dst, clean)?;
    }
    Ok(())
}

fn collect_dir_recursive_filtered(
    vault: &Vault,
    dir: &Path,
    archive_prefix: &str,
    user_filter: Option<&str>,
    has_accessible_ancestor: bool,
    acc: &mut CollectedEntries,
) -> Result<()> {
    let accessible_here = match user_filter {
        None => true,
        Some(uname) => {
            has_accessible_ancestor || vault.effective_access(archive_prefix, uname, false).is_some()
        }
    };

    let mut entries = Vec::new();
    for entry in fs::read_dir(dir)? {
        entries.push(entry?);
    }
    entries.sort_by_key(|e| e.file_name());

    let mut local_dirs = Vec::new();
    let mut local_files = Vec::new();

    for entry in entries {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let ft = entry.file_type()?;
        if ft.is_symlink() {
            continue;
        }
        let path = entry.path();
        let rel = format!("{archive_prefix}/{name}");
        if ft.is_dir() {
            local_dirs.push((path, rel));
        } else if ft.is_file() && accessible_here {
            if acc.files.len() + local_files.len() >= MAX_EXPORT_FILES {
                return Err(TabliauError::InvalidFormat(format!(
                    "l'export dépasse la limite de {MAX_EXPORT_FILES} fichiers"
                )));
            }
            let size = entry.metadata()?.len();
            let next_total = acc.total_bytes.saturating_add(size);
            if next_total > MAX_EXPORT_BYTES {
                return Err(TabliauError::InvalidFormat(
                    "l'export dépasse la taille maximale autorisée (512 Mo)".to_string(),
                ));
            }
            acc.total_bytes = next_total;
            local_files.push((rel, path, size));
        }
    }

    let before_dirs = acc.dirs.len();
    let before_files = acc.files.len();

    for (sub_path, sub_rel) in local_dirs {
        collect_dir_recursive_filtered(
            vault,
            &sub_path,
            &sub_rel,
            user_filter,
            accessible_here,
            acc,
        )?;
    }

    let has_child_content = acc.dirs.len() > before_dirs || acc.files.len() > before_files;
    if accessible_here || has_child_content {
        acc.dirs.push(archive_prefix.to_string());
        acc.files.extend(local_files);
    }

    Ok(())
}

fn collect_export_entries_filtered(
    vault: &Vault,
    rel_paths: &[String],
    user_filter: Option<&str>,
) -> Result<CollectedEntries> {
    let nodes = normalize_export_paths(vault, rel_paths)?;
    let mut acc = CollectedEntries {
        nodes_count: 0,
        dirs: Vec::new(),
        files: Vec::new(),
        total_bytes: 0,
    };

    for (norm, disk) in &nodes {
        let before_dirs = acc.dirs.len();
        let before_files = acc.files.len();
        collect_dir_recursive_filtered(vault, disk, norm, user_filter, false, &mut acc)?;
        if acc.dirs.len() > before_dirs || acc.files.len() > before_files {
            acc.nodes_count += 1;
        } else if user_filter.is_some() {
            return Err(TabliauError::InvalidPath(format!(
                "accès en lecture refusé sur {norm}"
            )));
        }
    }

    acc.dirs.sort();
    acc.files.sort_by(|a, b| a.0.cmp(&b.0));

    Ok(acc)
}

fn collect_export_entries(vault: &Vault, rel_paths: &[String]) -> Result<CollectedEntries> {
    collect_export_entries_filtered(vault, rel_paths, None)
}

fn compression_for_path(rel: &str) -> CompressionMethod {
    let ext = Path::new(rel)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    match ext.as_deref() {
        Some(
            "png" | "jpg" | "jpeg" | "webp" | "gif" | "mp4" | "webm" | "pdf" | "zip" | "gz"
            | "avif",
        ) => CompressionMethod::Stored,
        _ => CompressionMethod::Deflated,
    }
}

/// Vérifie que la destination d'export ne se situe pas à l'intérieur du coffre.
pub fn verify_dest_outside_vault(vault: &Vault, dest: &Path) -> Result<()> {
    let vault_canon = if vault.root().exists() {
        fs::canonicalize(vault.root())?
    } else {
        vault.root().to_path_buf()
    };

    let mut probe = dest.to_path_buf();
    while !probe.exists() {
        if let Some(parent) = probe.parent() {
            if parent.as_os_str().is_empty() {
                break;
            }
            probe = parent.to_path_buf();
        } else {
            break;
        }
    }

    if probe.exists() {
        let probe_canon = fs::canonicalize(&probe)?;
        if probe_canon.starts_with(&vault_canon) {
            return Err(TabliauError::InvalidPath(
                "la destination d'export ne peut pas être à l'intérieur du coffre".to_string(),
            ));
        }
    }

    Ok(())
}

fn write_collected_to_zip<W: Write + Seek>(
    collected: CollectedEntries,
    writer: W,
) -> Result<ExportReport> {
    let mut zip = ZipWriter::new(writer);

    let mut non_empty_dirs = HashSet::new();
    for (f, _, _) in &collected.files {
        let mut cur = Path::new(f).parent();
        while let Some(p) = cur {
            let s = p.to_string_lossy();
            if s.is_empty() {
                break;
            }
            non_empty_dirs.insert(s.into_owned());
            cur = p.parent();
        }
    }
    for d in &collected.dirs {
        let mut cur = Path::new(d).parent();
        while let Some(p) = cur {
            let s = p.to_string_lossy();
            if s.is_empty() {
                break;
            }
            non_empty_dirs.insert(s.into_owned());
            cur = p.parent();
        }
    }

    let dir_opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    for dir in &collected.dirs {
        if !non_empty_dirs.contains(dir) {
            let entry_name = if dir.ends_with('/') {
                dir.clone()
            } else {
                format!("{dir}/")
            };
            zip.add_directory(entry_name, dir_opts)
                .map_err(|e| TabliauError::InvalidFormat(format!("erreur ZIP : {e}")))?;
        }
    }

    for (rel, disk_path, _) in &collected.files {
        if Path::new(rel).file_name().and_then(|n| n.to_str()) == Some("_node.toml") {
            let raw = fs::read(disk_path)?;
            if let Some(clean) = sanitize_node_meta_bytes(&raw) {
                let opts = SimpleFileOptions::default().compression_method(compression_for_path(rel));
                zip.start_file(rel, opts)
                    .map_err(|e| TabliauError::InvalidFormat(format!("erreur ZIP : {e}")))?;
                zip.write_all(&clean)?;
            }
        } else {
            let opts = SimpleFileOptions::default().compression_method(compression_for_path(rel));
            zip.start_file(rel, opts)
                .map_err(|e| TabliauError::InvalidFormat(format!("erreur ZIP : {e}")))?;
            let mut src = File::open(disk_path)?;
            io::copy(&mut src, &mut zip)?;
        }
    }

    zip.finish()
        .map_err(|e| TabliauError::InvalidFormat(format!("erreur ZIP : {e}")))?;

    Ok(ExportReport {
        nodes_exported: collected.nodes_count,
        files_exported: collected.files.len(),
        total_bytes: collected.total_bytes,
        destination: None,
    })
}

/// Exporte un ou plusieurs nœuds du coffre vers un flux ZIP.
pub fn export_to_zip_writer<W: Write + Seek>(
    vault: &Vault,
    rel_paths: &[String],
    writer: W,
) -> Result<ExportReport> {
    let collected = collect_export_entries(vault, rel_paths)?;
    write_collected_to_zip(collected, writer)
}

/// Exporte un ou plusieurs nœuds du coffre dans un fichier ZIP écrit atomiquement.
pub fn export_to_zip_file(
    vault: &Vault,
    rel_paths: &[String],
    dest_zip: &Path,
) -> Result<ExportReport> {
    export_to_zip_file_filtered(vault, rel_paths, dest_zip, None)
}

/// Exporte un ou plusieurs nœuds en filtrant par les droits effectifs d'un utilisateur.
pub fn export_to_zip_file_for_user(
    vault: &Vault,
    rel_paths: &[String],
    dest_zip: &Path,
    username: &str,
    is_admin: bool,
) -> Result<ExportReport> {
    let filter = if is_admin { None } else { Some(username) };
    export_to_zip_file_filtered(vault, rel_paths, dest_zip, filter)
}

fn export_to_zip_file_filtered(
    vault: &Vault,
    rel_paths: &[String],
    dest_zip: &Path,
    user_filter: Option<&str>,
) -> Result<ExportReport> {
    verify_dest_outside_vault(vault, dest_zip)?;

    let collected = collect_export_entries_filtered(vault, rel_paths, user_filter)?;

    let parent = dest_zip
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;

    let tmp_path = parent.join(format!(".tabliau-export.{}.tmp", new_ulid()));
    let res = (|| -> Result<ExportReport> {
        let mut file = File::create(&tmp_path)?;
        let report = write_collected_to_zip(collected, &mut file)?;
        file.sync_all()?;
        fs::rename(&tmp_path, dest_zip)?;
        Ok(report)
    })();

    if res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }

    res
}

/// Exporte un ou plusieurs nœuds du coffre en copiant les fichiers bruts dans un dossier local.
pub fn export_to_dir(vault: &Vault, rel_paths: &[String], dest_dir: &Path) -> Result<ExportReport> {
    verify_dest_outside_vault(vault, dest_dir)?;
    let collected = collect_export_entries(vault, rel_paths)?;

    fs::create_dir_all(dest_dir)?;
    for dir in &collected.dirs {
        fs::create_dir_all(dest_dir.join(dir))?;
    }
    for (rel, disk_path, _) in &collected.files {
        let target = dest_dir.join(rel);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        if Path::new(rel).file_name().and_then(|n| n.to_str()) == Some("_node.toml") {
            copy_sanitized_node_toml(disk_path, &target)?;
        } else {
            fs::copy(disk_path, &target)?;
        }
    }

    Ok(ExportReport {
        nodes_exported: collected.nodes_count,
        files_exported: collected.files.len(),
        total_bytes: collected.total_bytes,
        destination: None,
    })
}

/// Génère un nom de fichier ZIP suggéré pour un export (`<slug>-YYYY-MM-DD.zip` ou `tabliau-export-YYYY-MM-DD.zip`).
pub fn suggested_export_filename(vault: &Vault, rel_paths: &[String]) -> String {
    let date = Utc::now().format("%Y-%m-%d");
    if let Ok(nodes) = normalize_export_paths(vault, rel_paths) {
        if nodes.len() == 1 {
            let last_seg = nodes[0]
                .0
                .rsplit('/')
                .next()
                .unwrap_or(&nodes[0].0);
            let slug = slugify(last_seg);
            return format!("{slug}-{date}.zip");
        }
    }
    format!("tabliau-export-{date}.zip")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::PageDoc;
    use std::io::Read;
    use tempfile::tempdir;
    use zip::ZipArchive;

    fn setup_sample_vault() -> (tempfile::TempDir, Vault) {
        let dir = tempdir().unwrap();
        let vault = Vault::open_or_init(dir.path()).unwrap();
        vault.create_container(None, "Travail").unwrap();
        vault.create_container(None, "Perso").unwrap();
        vault.create_container(None, "Vide").unwrap();

        let created = vault.create_page("travail", "Architecture").unwrap();
        let mut doc: PageDoc = created.doc;
        doc.canvas.blocks.insert(
            "b1".to_string(),
            crate::model::CanvasBlock {
                x: 0.0,
                y: 0.0,
                w: 320.0,
                h: None,
                z: 1,
                kind: crate::model::BlockKind::Text { bg: None },
            },
        );
        doc.markdown_blocks
            .insert("b1".to_string(), "Contenu Markdown de test".to_string());
        vault.save_page(&created.rel_path, &mut doc).unwrap();
        vault
            .store_page_asset(&created.rel_path, b"PNGDATA", "png", None)
            .unwrap();

        let perso_page = vault.create_page("perso", "Notes").unwrap();
        let mut pdoc = perso_page.doc;
        pdoc.markdown_blocks
            .insert("b2".to_string(), "Notes personnelles".to_string());
        vault.save_page(&perso_page.rel_path, &mut pdoc).unwrap();

        (dir, vault)
    }

    #[test]
    fn export_zip_includes_pages_assets_and_empty_dirs_and_excludes_hidden() {
        let (_vdir, vault) = setup_sample_vault();
        fs::write(vault.root().join("travail/.secret"), b"cache").unwrap();

        let out_dir = tempdir().unwrap();
        let zip_path = out_dir.path().join("export.zip");

        let report = export_to_zip_file(
            &vault,
            &["travail".to_string(), "vide".to_string()],
            &zip_path,
        )
        .unwrap();

        assert_eq!(report.nodes_exported, 2);
        assert!(report.files_exported >= 4);

        let file = File::open(&zip_path).unwrap();
        let mut archive = ZipArchive::new(file).unwrap();
        let mut names = Vec::new();
        for i in 0..archive.len() {
            names.push(archive.by_index(i).unwrap().name().to_string());
        }

        assert!(names.iter().any(|n| n == "travail/architecture/index.md"));
        assert!(names.iter().any(|n| n == "travail/architecture/canvas.json"));
        assert!(names.iter().any(|n| n == "travail/_node.toml"));
        assert!(names
            .iter()
            .any(|n| n.starts_with("travail/architecture/assets/") && n.ends_with(".png")));
        assert!(names.iter().any(|n| n == "vide/_node.toml"));
        assert!(!names.iter().any(|n| n.contains(".tabliau")));
        assert!(!names.iter().any(|n| n.contains(".secret")));

        let mut md = String::new();
        archive
            .by_name("travail/architecture/index.md")
            .unwrap()
            .read_to_string(&mut md)
            .unwrap();
        assert!(md.contains("Contenu Markdown de test"));
    }

    #[test]
    fn export_deduplicates_ancestor_and_descendant() {
        let (_vdir, vault) = setup_sample_vault();
        let out_dir = tempdir().unwrap();
        let zip_path = out_dir.path().join("dedup.zip");

        let report = export_to_zip_file(
            &vault,
            &[
                "travail/architecture".to_string(),
                "travail".to_string(),
                "travail".to_string(),
            ],
            &zip_path,
        )
        .unwrap();

        assert_eq!(report.nodes_exported, 1);
    }

    #[test]
    fn export_to_dir_copies_files_and_rejects_vault_internal_dest() {
        let (_vdir, vault) = setup_sample_vault();
        let out_dir = tempdir().unwrap();
        let dest = out_dir.path().join("backup");

        let report = export_to_dir(&vault, &["perso".to_string()], &dest).unwrap();
        assert_eq!(report.nodes_exported, 1);
        assert!(dest.join("perso/notes/index.md").is_file());
        assert!(dest.join("perso/notes/canvas.json").is_file());

        let inside = vault.root().join("exports");
        assert!(export_to_dir(&vault, &["perso".to_string()], &inside).is_err());
        assert!(export_to_zip_file(&vault, &["perso".to_string()], &inside.join("a.zip")).is_err());
    }

    #[test]
    fn export_rejects_invalid_paths_and_skips_symlinks() {
        let (_vdir, vault) = setup_sample_vault();
        let out_dir = tempdir().unwrap();

        assert!(export_to_zip_file(&vault, &[], &out_dir.path().join("e.zip")).is_err());
        assert!(
            export_to_zip_file(&vault, &["".to_string()], &out_dir.path().join("e.zip")).is_err()
        );
        assert!(
            export_to_zip_file(&vault, &[".".to_string()], &out_dir.path().join("e.zip")).is_err()
        );
        assert!(export_to_zip_file(
            &vault,
            &[".tabliau".to_string()],
            &out_dir.path().join("e.zip")
        )
        .is_err());
        assert!(export_to_zip_file(
            &vault,
            &["../nope".to_string()],
            &out_dir.path().join("e.zip")
        )
        .is_err());
        assert!(export_to_zip_file(
            &vault,
            &["inexistant".to_string()],
            &out_dir.path().join("e.zip")
        )
        .is_err());

        #[cfg(unix)]
        {
            let outside = tempdir().unwrap();
            let secret = outside.path().join("secret.txt");
            fs::write(&secret, b"top-secret").unwrap();
            std::os::unix::fs::symlink(&secret, vault.root().join("travail/leak.txt")).unwrap();

            let zip_path = out_dir.path().join("nosym.zip");
            export_to_zip_file(&vault, &["travail".to_string()], &zip_path).unwrap();
            let archive = ZipArchive::new(File::open(&zip_path).unwrap()).unwrap();
            assert!(archive.file_names().all(|n| !n.contains("leak.txt")));
        }
    }

    #[test]
    fn export_filtered_for_user_includes_only_shared_descendants_and_strips_acl() {
        let (_vdir, vault) = setup_sample_vault();
        vault
            .set_node_owner("travail", "boss")
            .unwrap();
        let priv_page = vault.create_page("travail", "Secret").unwrap();
        vault
            .set_node_sharing(
                "travail/architecture",
                vec![
                    crate::model::ShareEntry {
                        username: "alice".to_string(),
                        access: crate::model::ShareAccess::Read,
                    },
                    crate::model::ShareEntry {
                        username: "bob".to_string(),
                        access: crate::model::ShareAccess::Write,
                    },
                ],
            )
            .unwrap();

        let out_dir = tempdir().unwrap();
        let zip_path = out_dir.path().join("alice.zip");
        export_to_zip_file_for_user(
            &vault,
            &["travail".to_string()],
            &zip_path,
            "alice",
            false,
        )
        .unwrap();

        let mut archive = ZipArchive::new(File::open(&zip_path).unwrap()).unwrap();
        let names: Vec<String> = archive.file_names().map(str::to_string).collect();
        assert!(names.contains(&"travail/architecture/index.md".to_string()));
        assert!(!names.iter().any(|n| n.starts_with(&priv_page.rel_path)));
        assert!(!names.contains(&"travail/_node.toml".to_string()));

        let mut node_toml = String::new();
        archive
            .by_name("travail/architecture/_node.toml")
            .unwrap()
            .read_to_string(&mut node_toml)
            .unwrap();
        assert!(!node_toml.contains("shared_with"));
        assert!(!node_toml.contains("owner"));

        // B-85 : un _node.toml corrompu ne doit pas être copié brut
        fs::write(
            vault.root().join("travail/architecture/_node.toml"),
            "owner = \"boss\"\n[[shared_with]]\nusername = \"bob\"\nbroken = [\n",
        )
        .unwrap();
        let zip_corrupt = out_dir.path().join("corrupt.zip");
        export_to_zip_file(&vault, &["travail/architecture".to_string()], &zip_corrupt).unwrap();
        let archive2 = ZipArchive::new(File::open(&zip_corrupt).unwrap()).unwrap();
        assert!(archive2
            .file_names()
            .all(|n| n != "travail/architecture/_node.toml"));
    }
}
