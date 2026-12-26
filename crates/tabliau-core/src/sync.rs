use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File};
use std::io::BufReader;
use std::path::{Component, Path};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reqwest::Client;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

use crate::error::{Result, TabliauError};
use crate::fs_atomic::{resolve_safe_rel_path, write_atomic};
use crate::model::new_ulid;
use crate::vault::{read_optional_node_meta, Vault};

const MAX_SYNC_FILE_BYTES: u64 = 100 * 1024 * 1024;

/// Métadonnées d'un fichier synchronisable dans le coffre.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncFileEntry {
    pub rel_path: String,
    pub sha256: String,
    pub size: u64,
    pub modified_ms: i64,
}

/// Manifeste complet des fichiers synchronisables et suppressions d'un coffre.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncManifest {
    pub vault_id: String,
    pub files: BTreeMap<String, SyncFileEntry>,
    #[serde(default)]
    pub tombstones: BTreeMap<String, i64>,
}

/// Plan différentiel de synchronisation entre coffre local et serveur distant.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncPlan {
    pub to_upload: Vec<String>,
    pub to_download: Vec<String>,
    pub to_delete_remote: Vec<String>,
    pub to_delete_local: Vec<String>,
    pub in_sync: usize,
}

/// Bilan chiffré d'une synchronisation exécutée.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncReport {
    pub uploaded: usize,
    pub downloaded: usize,
    #[serde(default)]
    pub deleted_local: usize,
    #[serde(default)]
    pub deleted_remote: usize,
    pub in_sync: usize,
}

/// Vérifie qu'un chemin relatif est synchronisable (pas absolu, pas de `..`, aucun segment caché `.`).
pub fn is_syncable_rel_path(rel_path: &str) -> bool {
    if rel_path.is_empty() {
        return false;
    }
    let path = Path::new(rel_path);
    if path.is_absolute() {
        return false;
    }
    let mut has_normal = false;
    for comp in path.components() {
        match comp {
            Component::Normal(part) => {
                let s = part.to_string_lossy();
                if s.is_empty() || s.starts_with('.') {
                    return false;
                }
                has_normal = true;
            }
            _ => return false,
        }
    }
    has_normal
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// Entrée persistée dans `.tabliau/hash_cache.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct CachedHash {
    size: u64,
    modified_ms: i64,
    sha256: String,
}

/// Charge les tombstones de suppression depuis `.tabliau/tombstones.json`.
pub fn load_tombstones(vault: &Vault) -> BTreeMap<String, i64> {
    let path = vault.root().join(".tabliau").join("tombstones.json");
    let Ok(raw) = fs::read_to_string(path) else {
        return BTreeMap::new();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

/// Sauvegarde atomiquement `.tabliau/tombstones.json`.
pub fn save_tombstones(vault: &Vault, map: &BTreeMap<String, i64>) -> Result<()> {
    let path = vault.root().join(".tabliau").join("tombstones.json");
    let json = serde_json::to_string_pretty(map)?;
    write_atomic(&path, json.as_bytes())
}

/// Enregistre la suppression d'un lot de chemins relatifs en une seule écriture atomique.
pub fn record_tombstones(vault: &Vault, rel_paths: &[String]) -> Result<()> {
    let mut map = load_tombstones(vault);
    let now = now_ms();
    let mut changed = false;
    for rel_path in rel_paths {
        if is_syncable_rel_path(rel_path) {
            map.insert(rel_path.clone(), now);
            changed = true;
        }
    }
    if changed {
        save_tombstones(vault, &map)?;
    }
    Ok(())
}

/// Enregistre la suppression d'un chemin relatif pour éviter sa résurrection lors d'une synchro.
pub fn record_tombstone(vault: &Vault, rel_path: &str) -> Result<()> {
    record_tombstones(vault, &[rel_path.to_string()])
}

/// Détermine si un nœud ou fichier est synchronisable en héritant du drapeau `sync` de ses ancêtres.
pub fn is_node_synced_at(root: &Path, rel_path: &str) -> bool {
    let mut effective = true;
    let mut cur = root.to_path_buf();
    for comp in Path::new(rel_path).components() {
        if let Component::Normal(part) = comp {
            cur.push(part);
            if cur.is_dir() {
                if let Some(meta) = read_optional_node_meta(&cur.join("_node.toml")) {
                    if let Some(explicit) = meta.sync {
                        effective = explicit;
                    }
                }
            }
        }
    }
    effective
}

fn sha256_file(path: &Path) -> Result<String> {
    let file = File::open(path)?;
    let mut reader = BufReader::with_capacity(64 * 1024, file);
    let mut hasher = Sha256::new();
    std::io::copy(&mut reader, &mut hasher)?;
    let digest = hasher.finalize();
    Ok(crate::fs_atomic::encode_hex(&digest))
}

fn load_hash_cache(vault: &Vault) -> BTreeMap<String, CachedHash> {
    let path = vault.root().join(".tabliau").join("hash_cache.json");
    let Ok(raw) = fs::read_to_string(path) else {
        return BTreeMap::new();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

fn save_hash_cache(vault: &Vault, cache: &BTreeMap<String, CachedHash>) {
    let path = vault.root().join(".tabliau").join("hash_cache.json");
    if let Ok(json) = serde_json::to_string(cache) {
        let _ = crate::fs_atomic::write_atomic_fast(&path, json.as_bytes());
    }
}

fn collect_manifest_dir(
    dir: &Path,
    rel_prefix: &str,
    parent_sync: bool,
    files: &mut BTreeMap<String, SyncFileEntry>,
    prev_cache: &BTreeMap<String, CachedHash>,
    next_cache: &mut BTreeMap<String, CachedHash>,
) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let rel_path = if rel_prefix.is_empty() {
            name
        } else {
            format!("{rel_prefix}/{name}")
        };
        let path = entry.path();
        let meta = entry.metadata()?;
        if meta.is_dir() {
            let dir_sync = read_optional_node_meta(&path.join("_node.toml"))
                .and_then(|m| m.sync)
                .unwrap_or(parent_sync);
            collect_manifest_dir(&path, &rel_path, dir_sync, files, prev_cache, next_cache)?;
        } else if meta.is_file() {
            if !parent_sync {
                continue;
            }
            let size = meta.len();
            let modified_ms = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
                .unwrap_or(0);
            let sha256 = match prev_cache.get(&rel_path) {
                Some(cached) if cached.size == size && cached.modified_ms == modified_ms => {
                    cached.sha256.clone()
                }
                _ => sha256_file(&path)?,
            };
            next_cache.insert(
                rel_path.clone(),
                CachedHash {
                    size,
                    modified_ms,
                    sha256: sha256.clone(),
                },
            );
            files.insert(
                rel_path.clone(),
                SyncFileEntry {
                    rel_path,
                    sha256,
                    size,
                    modified_ms,
                },
            );
        }
    }
    Ok(())
}

/// Construit le manifeste de synchronisation en parcourant le coffre sur disque (avec cache SHA-256 par `(size, mtime)`).
pub fn build_manifest(vault: &Vault) -> Result<SyncManifest> {
    let vault_id = vault
        .read_vault_meta()
        .map(|m| m.id)
        .unwrap_or_else(|_| "unknown".to_string());
    let prev_cache = load_hash_cache(vault);
    let mut next_cache = BTreeMap::new();
    let mut files = BTreeMap::new();
    collect_manifest_dir(vault.root(), "", true, &mut files, &prev_cache, &mut next_cache)?;
    if next_cache != prev_cache {
        save_hash_cache(vault, &next_cache);
    }

    let mut tombstones = load_tombstones(vault);
    tombstones.retain(|rel_path, deleted_ms| {
        files
            .get(rel_path)
            .is_none_or(|entry| entry.modified_ms <= *deleted_ms)
    });

    Ok(SyncManifest {
        vault_id,
        files,
        tombstones,
    })
}

/// Calcule le plan différentiel (Last-Write-Wins sur `modified_ms` + propagation des suppressions).
pub fn compute_sync_plan(local: &SyncManifest, remote: &SyncManifest) -> SyncPlan {
    let mut plan = SyncPlan::default();

    for (path, local_entry) in &local.files {
        match remote.files.get(path) {
            None => {
                if remote
                    .tombstones
                    .get(path)
                    .is_some_and(|&del_ms| del_ms >= local_entry.modified_ms)
                {
                    plan.to_delete_local.push(path.clone());
                } else {
                    plan.to_upload.push(path.clone());
                }
            }
            Some(remote_entry) => {
                if local_entry.sha256 == remote_entry.sha256 {
                    plan.in_sync += 1;
                } else if local_entry.modified_ms >= remote_entry.modified_ms {
                    plan.to_upload.push(path.clone());
                } else {
                    plan.to_download.push(path.clone());
                }
            }
        }
    }

    for (path, remote_entry) in &remote.files {
        if !local.files.contains_key(path) {
            if local
                .tombstones
                .get(path)
                .is_some_and(|&del_ms| del_ms >= remote_entry.modified_ms)
            {
                plan.to_delete_remote.push(path.clone());
            } else {
                plan.to_download.push(path.clone());
            }
        }
    }

    plan
}

fn attach_auth(req: reqwest::RequestBuilder, token: Option<&str>) -> reqwest::RequestBuilder {
    if let Some(t) = token.map(str::trim).filter(|s| !s.is_empty()) {
        req.bearer_auth(t)
    } else {
        req
    }
}

fn sync_file_url(base: &str, rel_path: &str) -> Result<url::Url> {
    let mut u = url::Url::parse(&format!("{base}/api/sync/file"))
        .map_err(|e| TabliauError::InvalidFormat(e.to_string()))?;
    u.query_pairs_mut().append_pair("path", rel_path);
    Ok(u)
}

pub fn prune_empty_parents(root: &Path, file_path: &Path) {
    let mut cur = file_path.parent();
    while let Some(dir) = cur {
        if dir == root {
            break;
        }
        let is_empty = fs::read_dir(dir)
            .map(|mut it| it.next().is_none())
            .unwrap_or(false);
        if !is_empty {
            break;
        }
        if fs::remove_dir(dir).is_err() {
            break;
        }
        cur = dir.parent();
    }
}

fn is_starter_only_manifest(manifest: &SyncManifest) -> bool {
    const STARTER_PATHS: [&str; 4] = [
        "bienvenue/_node.toml",
        "bienvenue/premiere-toile/_node.toml",
        "bienvenue/premiere-toile/index.md",
        "bienvenue/premiere-toile/canvas.json",
    ];
    manifest
        .files
        .keys()
        .all(|k| STARTER_PATHS.contains(&k.as_str()))
}

fn is_node_synced_cached(
    root: &Path,
    rel_path: &str,
    cache: &mut HashMap<String, bool>,
) -> bool {
    let dir_key = Path::new(rel_path)
        .parent()
        .and_then(|p| p.to_str())
        .unwrap_or("")
        .to_string();
    if let Some(&cached) = cache.get(&dir_key) {
        return cached;
    }
    let val = is_node_synced_at(root, rel_path);
    cache.insert(dir_key, val);
    val
}

/// Synchronise le coffre local avec un serveur `tabliau-server` distant.
pub async fn sync_with_remote(
    vault: &Vault,
    server_url: &str,
    token: Option<&str>,
) -> Result<SyncReport> {
    let base = server_url.trim().trim_end_matches('/');
    if !base.starts_with("http://") && !base.starts_with("https://") {
        return Err(TabliauError::InvalidFormat(
            "l'URL du serveur doit commencer par http:// ou https://".to_string(),
        ));
    }

    let ua = format!("Tabliau/{}", crate::VERSION);
    let client = Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(60))
        .user_agent(ua)
        .build()
        .map_err(|e| TabliauError::InvalidFormat(e.to_string()))?;

    let resp = attach_auth(client.get(format!("{base}/api/sync/manifest")), token)
        .send()
        .await
        .map_err(|e| TabliauError::InvalidFormat(format!("échec connexion serveur : {e}")))?;

    if !resp.status().is_success() {
        return Err(TabliauError::InvalidFormat(format!(
            "le serveur a répondu HTTP {}",
            resp.status()
        )));
    }

    let remote_manifest: SyncManifest = resp
        .json()
        .await
        .map_err(|e| TabliauError::InvalidFormat(format!("manifeste distant invalide : {e}")))?;

    let vault_for_manifest = vault.clone();
    let mut local_manifest = tokio::task::spawn_blocking(move || build_manifest(&vault_for_manifest))
        .await
        .map_err(|e| TabliauError::InvalidFormat(format!("manifeste interrompu : {e}")))??;
    if local_manifest.vault_id != remote_manifest.vault_id {
        let local_starter = is_starter_only_manifest(&local_manifest);
        let remote_starter = is_starter_only_manifest(&remote_manifest);
        if local_starter || remote_starter {
            if let Ok(mut meta) = vault.read_vault_meta() {
                meta.id = remote_manifest.vault_id.clone();
                if let Ok(toml_str) = toml::to_string_pretty(&meta) {
                    let _ = write_atomic(
                        &vault.root().join(".tabliau").join("vault.toml"),
                        toml_str.as_bytes(),
                    );
                }
            }
            if local_starter && !remote_manifest.files.is_empty() {
                local_manifest.files.clear();
            }
        } else {
            return Err(TabliauError::InvalidFormat(
                "coffres incompatibles (vault_id différents)".to_string(),
            ));
        }
    }

    let plan = compute_sync_plan(&local_manifest, &remote_manifest);
    let mut sync_cache: HashMap<String, bool> = HashMap::new();

    const SYNC_CONCURRENCY: usize = 4;
    let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(SYNC_CONCURRENCY));

    let mut uploaded = 0usize;
    let mut upload_set = tokio::task::JoinSet::new();
    for rel_path in &plan.to_upload {
        if !is_syncable_rel_path(rel_path) {
            continue;
        }
        let rel_path = rel_path.clone();
        let permit = std::sync::Arc::clone(&sem)
            .acquire_owned()
            .await
            .map_err(|e| TabliauError::InvalidFormat(e.to_string()))?;
        let client = client.clone();
        let root = vault.root().to_path_buf();
        let base = base.to_string();
        let token = token.map(str::to_string);
        upload_set.spawn(async move {
            let _permit = permit;
            tokio::time::timeout(Duration::from_secs(600), async move {
                let disk_path = resolve_safe_rel_path(&root, &rel_path)?;
                let meta = tokio::fs::metadata(&disk_path).await?;
                if meta.len() > MAX_SYNC_FILE_BYTES {
                    return Err(TabliauError::InvalidFormat(format!(
                        "fichier trop volumineux pour la synchronisation (> 100 Mo) : {rel_path}"
                    )));
                }
                let file = tokio::fs::File::open(&disk_path).await?;
                let put_resp = attach_auth(
                    client
                        .put(sync_file_url(&base, &rel_path)?)
                        .header(reqwest::header::CONTENT_LENGTH, meta.len())
                        .body(reqwest::Body::from(file)),
                    token.as_deref(),
                )
                .send()
                .await
                .map_err(|e| TabliauError::InvalidFormat(format!("échec upload {rel_path} : {e}")))?;
                if !put_resp.status().is_success() {
                    return Err(TabliauError::InvalidFormat(format!(
                        "échec upload {rel_path} : HTTP {}",
                        put_resp.status()
                    )));
                }
                Ok::<_, TabliauError>(())
            })
            .await
            .map_err(|_| TabliauError::InvalidFormat("délai d'upload dépassé".to_string()))?
        });
    }
    while let Some(res) = upload_set.join_next().await {
        res.map_err(|e| TabliauError::InvalidFormat(format!("tâche upload : {e}")))??;
        uploaded += 1;
    }

    let mut downloaded = 0usize;
    let mut download_set = tokio::task::JoinSet::new();
    for rel_path in &plan.to_download {
        if !is_syncable_rel_path(rel_path)
            || !is_node_synced_cached(vault.root(), rel_path, &mut sync_cache)
        {
            continue;
        }
        let rel_path = rel_path.clone();
        let permit = std::sync::Arc::clone(&sem)
            .acquire_owned()
            .await
            .map_err(|e| TabliauError::InvalidFormat(e.to_string()))?;
        let client = client.clone();
        let root = vault.root().to_path_buf();
        let base = base.to_string();
        let token = token.map(str::to_string);
        let expected = remote_manifest.files.get(&rel_path).cloned();
        download_set.spawn(async move {
            let _permit = permit;
            tokio::time::timeout(Duration::from_secs(600), async move {
                let mut get_resp = attach_auth(client.get(sync_file_url(&base, &rel_path)?), token.as_deref())
                    .send()
                    .await
                    .map_err(|e| {
                        TabliauError::InvalidFormat(format!("échec download {rel_path} : {e}"))
                    })?;
                if !get_resp.status().is_success() {
                    return Err(TabliauError::InvalidFormat(format!(
                        "échec download {rel_path} : HTTP {}",
                        get_resp.status()
                    )));
                }

                let disk_path = resolve_safe_rel_path(&root, &rel_path)?;
                let parent = disk_path
                    .parent()
                    .ok_or_else(|| TabliauError::InvalidPath(rel_path.clone()))?;
                tokio::fs::create_dir_all(parent).await?;
                let tmp_name = format!(
                    ".{}.tabliau.tmp.{}",
                    disk_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("sync"),
                    new_ulid()
                );
                let tmp_path = parent.join(tmp_name);
                let mut total_written: u64 = 0;
                let mut hasher = Sha256::new();

                let stream_res: Result<()> = async {
                    let mut file = tokio::fs::File::create(&tmp_path).await?;
                    while let Some(chunk) = get_resp
                        .chunk()
                        .await
                        .map_err(|e| TabliauError::InvalidFormat(format!("lecture {rel_path} : {e}")))?
                    {
                        total_written = total_written.saturating_add(chunk.len() as u64);
                        if total_written > MAX_SYNC_FILE_BYTES {
                            return Err(TabliauError::InvalidFormat(format!(
                                "fichier distant trop volumineux (> 100 Mo) : {rel_path}"
                            )));
                        }
                        hasher.update(&chunk);
                        file.write_all(&chunk).await?;
                    }
                    file.flush().await?;
                    file.sync_all().await?;
                    Ok(())
                }
                .await;

                if let Err(err) = stream_res {
                    let _ = tokio::fs::remove_file(&tmp_path).await;
                    return Err(err);
                }
                if let Some(expected) = expected {
                    let actual_sha = crate::fs_atomic::encode_hex(&hasher.finalize());
                    if total_written != expected.size || actual_sha != expected.sha256 {
                        let _ = tokio::fs::remove_file(&tmp_path).await;
                        return Err(TabliauError::InvalidFormat(format!(
                            "intégrité invalide après téléchargement : {rel_path}"
                        )));
                    }
                }
                if let Err(err) = tokio::fs::rename(&tmp_path, &disk_path).await {
                    let _ = tokio::fs::remove_file(&tmp_path).await;
                    return Err(err.into());
                }
                Ok::<_, TabliauError>(())
            })
            .await
            .map_err(|_| TabliauError::InvalidFormat("délai de download dépassé".to_string()))?
        });
    }
    while let Some(res) = download_set.join_next().await {
        res.map_err(|e| TabliauError::InvalidFormat(format!("tâche download : {e}")))??;
        downloaded += 1;
    }

    let mut deleted_remote = 0usize;
    for rel_path in &plan.to_delete_remote {
        if !is_syncable_rel_path(rel_path)
            || !is_node_synced_cached(vault.root(), rel_path, &mut sync_cache)
        {
            continue;
        }
        let del_resp = attach_auth(client.delete(sync_file_url(base, rel_path)?), token)
            .send()
            .await
            .map_err(|e| TabliauError::InvalidFormat(format!("échec suppression {rel_path} : {e}")))?;
        if del_resp.status().is_success() || del_resp.status().as_u16() == 404 {
            deleted_remote += 1;
        } else {
            return Err(TabliauError::InvalidFormat(format!(
                "échec suppression distante {rel_path} : HTTP {}",
                del_resp.status()
            )));
        }
    }

    let mut deleted_local = 0usize;
    for rel_path in &plan.to_delete_local {
        if !is_syncable_rel_path(rel_path) || !is_node_synced_at(vault.root(), rel_path) {
            continue;
        }
        let disk_path = resolve_safe_rel_path(vault.root(), rel_path)?;
        if disk_path.is_file() {
            fs::remove_file(&disk_path)?;
            prune_empty_parents(vault.root(), &disk_path);
            record_tombstone(vault, rel_path)?;
            deleted_local += 1;
        }
    }

    Ok(SyncReport {
        uploaded,
        downloaded,
        deleted_local,
        deleted_remote,
        in_sync: plan.in_sync,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn build_manifest_ignores_hidden_tabliau_dir() {
        let tmp = tempdir().unwrap();
        let vault = Vault::open_or_init(tmp.path()).unwrap();
        let nb = vault.create_container(None, "Notes").unwrap();
        let _page = vault.create_page(&nb.rel_path, "Test").unwrap();

        let manifest = build_manifest(&vault).unwrap();
        assert!(!manifest.files.is_empty());
        assert!(manifest
            .files
            .keys()
            .all(|k| !k.starts_with(".tabliau") && is_syncable_rel_path(k)));
        assert!(manifest.files.contains_key("notes/test/index.md"));
    }

    #[test]
    fn compute_sync_plan_handles_upload_download_and_lww() {
        let mut local_files = BTreeMap::new();
        local_files.insert(
            "same.md".to_string(),
            SyncFileEntry {
                rel_path: "same.md".to_string(),
                sha256: "aaa".to_string(),
                size: 10,
                modified_ms: 100,
            },
        );
        local_files.insert(
            "local_only.md".to_string(),
            SyncFileEntry {
                rel_path: "local_only.md".to_string(),
                sha256: "bbb".to_string(),
                size: 10,
                modified_ms: 100,
            },
        );
        local_files.insert(
            "newer_local.md".to_string(),
            SyncFileEntry {
                rel_path: "newer_local.md".to_string(),
                sha256: "ccc".to_string(),
                size: 10,
                modified_ms: 200,
            },
        );
        local_files.insert(
            "newer_remote.md".to_string(),
            SyncFileEntry {
                rel_path: "newer_remote.md".to_string(),
                sha256: "ddd".to_string(),
                size: 10,
                modified_ms: 100,
            },
        );

        let mut remote_files = BTreeMap::new();
        remote_files.insert(
            "same.md".to_string(),
            SyncFileEntry {
                rel_path: "same.md".to_string(),
                sha256: "aaa".to_string(),
                size: 10,
                modified_ms: 100,
            },
        );
        remote_files.insert(
            "remote_only.md".to_string(),
            SyncFileEntry {
                rel_path: "remote_only.md".to_string(),
                sha256: "eee".to_string(),
                size: 10,
                modified_ms: 100,
            },
        );
        remote_files.insert(
            "newer_local.md".to_string(),
            SyncFileEntry {
                rel_path: "newer_local.md".to_string(),
                sha256: "xxx".to_string(),
                size: 10,
                modified_ms: 150,
            },
        );
        remote_files.insert(
            "newer_remote.md".to_string(),
            SyncFileEntry {
                rel_path: "newer_remote.md".to_string(),
                sha256: "yyy".to_string(),
                size: 10,
                modified_ms: 250,
            },
        );

        let local = SyncManifest {
            vault_id: "v1".to_string(),
            files: local_files,
            tombstones: BTreeMap::new(),
        };
        let remote = SyncManifest {
            vault_id: "v1".to_string(),
            files: remote_files,
            tombstones: BTreeMap::new(),
        };

        let plan = compute_sync_plan(&local, &remote);
        assert_eq!(plan.in_sync, 1);
        assert_eq!(
            plan.to_upload,
            vec!["local_only.md".to_string(), "newer_local.md".to_string()]
        );
        assert_eq!(
            plan.to_download,
            vec!["newer_remote.md".to_string(), "remote_only.md".to_string()]
        );
    }

    #[test]
    fn compute_sync_plan_propagates_tombstones() {
        let mut local_files = BTreeMap::new();
        local_files.insert(
            "deleted_on_server.md".to_string(),
            SyncFileEntry {
                rel_path: "deleted_on_server.md".to_string(),
                sha256: "aaa".to_string(),
                size: 10,
                modified_ms: 100,
            },
        );
        let mut local_tombstones = BTreeMap::new();
        local_tombstones.insert("deleted_locally.md".to_string(), 200);

        let mut remote_files = BTreeMap::new();
        remote_files.insert(
            "deleted_locally.md".to_string(),
            SyncFileEntry {
                rel_path: "deleted_locally.md".to_string(),
                sha256: "bbb".to_string(),
                size: 10,
                modified_ms: 100,
            },
        );
        let mut remote_tombstones = BTreeMap::new();
        remote_tombstones.insert("deleted_on_server.md".to_string(), 200);

        let local = SyncManifest {
            vault_id: "v1".to_string(),
            files: local_files,
            tombstones: local_tombstones,
        };
        let remote = SyncManifest {
            vault_id: "v1".to_string(),
            files: remote_files,
            tombstones: remote_tombstones,
        };

        let plan = compute_sync_plan(&local, &remote);
        assert_eq!(plan.to_delete_local, vec!["deleted_on_server.md".to_string()]);
        assert_eq!(plan.to_delete_remote, vec!["deleted_locally.md".to_string()]);
        assert!(plan.to_upload.is_empty());
        assert!(plan.to_download.is_empty());
    }

    #[test]
    fn is_syncable_rel_path_rejects_unsafe_paths() {
        assert!(is_syncable_rel_path("carnet/page/index.md"));
        assert!(!is_syncable_rel_path(".tabliau/index.db"));
        assert!(!is_syncable_rel_path("../secret"));
        assert!(!is_syncable_rel_path("/etc/passwd"));
        assert!(!is_syncable_rel_path(""));
    }

    #[test]
    fn build_manifest_populates_hash_cache_and_prune_removes_empty_dirs() {
        let tmp = tempdir().unwrap();
        let vault = Vault::open_or_init(tmp.path()).unwrap();
        let nb = vault.create_container(None, "Notes").unwrap();
        let page = vault.create_page(&nb.rel_path, "Ephemeral").unwrap();

        let m1 = build_manifest(&vault).unwrap();
        assert!(tmp.path().join(".tabliau/hash_cache.json").is_file());
        let m2 = build_manifest(&vault).unwrap();
        assert_eq!(m1.files, m2.files);

        let page_dir = tmp.path().join(&page.rel_path);
        for name in ["index.md", "canvas.json", "_node.toml"] {
            let p = page_dir.join(name);
            if p.is_file() {
                fs::remove_file(&p).unwrap();
                prune_empty_parents(vault.root(), &p);
            }
        }
        assert!(!page_dir.exists());
        assert!(vault.root().exists());
    }

    #[test]
    fn build_manifest_respects_selective_sync_inheritance() {
        let tmp = tempdir().unwrap();
        let vault = Vault::open_or_init(tmp.path()).unwrap();

        let priv_nb = vault.create_container(None, "Privé").unwrap();
        vault.create_page(&priv_nb.rel_path, "Secret").unwrap();
        vault.set_node_sync(&priv_nb.rel_path, Some(false)).unwrap();

        let work_nb = vault.create_container(None, "Travail").unwrap();
        let local_sec = vault
            .create_container(Some(&work_nb.rel_path), "Local")
            .unwrap();
        vault.set_node_sync(&local_sec.rel_path, Some(false)).unwrap();
        let local_page = vault.create_page(&local_sec.rel_path, "Brouillon").unwrap();
        let shared_page = vault
            .create_page(&local_sec.rel_path, "Partagée")
            .unwrap();
        vault
            .set_node_sync(&shared_page.rel_path, Some(true))
            .unwrap();

        let manifest = build_manifest(&vault).unwrap();
        assert!(!manifest
            .files
            .keys()
            .any(|k| k.starts_with(&format!("{}/", priv_nb.rel_path))));
        assert!(!manifest
            .files
            .keys()
            .any(|k| k.starts_with(&format!("{}/", local_page.rel_path))));
        assert!(manifest
            .files
            .contains_key(&format!("{}/index.md", shared_page.rel_path)));
    }
}
