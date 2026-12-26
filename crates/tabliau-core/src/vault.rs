use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::assets::{list_assets, store_asset, store_asset_from_file};
use crate::error::{Result, TabliauError};
use crate::fs_atomic::{
    resolve_safe_node_path, resolve_safe_rel_path, slugify, write_atomic, write_atomic_fast,
};
use crate::index::SearchIndex;
use crate::markdown::{parse_index_md, reconcile_page, sanitize_title, serialize_index_md};
use crate::model::{
    new_block_id, new_ulid, BlockKind, CanvasBlock, CanvasDoc, NodeMeta, PageDoc, ShareAccess,
    ShareEntry, VaultMeta, SCHEMA_VERSION,
};
use crate::sync::{is_node_synced_at, record_tombstones};

type CorruptLogKey = (PathBuf, Option<SystemTime>);

fn log_corrupt_once(path: &Path, kind: &str, err: &str) {
    static SEEN: OnceLock<Mutex<HashSet<CorruptLogKey>>> = OnceLock::new();
    let mtime = fs::metadata(path).and_then(|m| m.modified()).ok();
    let key = (path.to_path_buf(), mtime);
    let cache = SEEN.get_or_init(|| Mutex::new(HashSet::new()));
    if let Ok(mut guard) = cache.lock() {
        if guard.len() > 1024 {
            guard.clear();
        }
        if !guard.insert(key) {
            return;
        }
    }
    eprintln!("tabliau: {kind} corrompu ({}): {err}", path.display());
}

fn should_fsync_page(page_dir: &Path, durable: bool) -> bool {
    const FSYNC_INTERVAL: Duration = Duration::from_secs(600);
    static LAST_FSYNC: OnceLock<Mutex<HashMap<PathBuf, Instant>>> = OnceLock::new();
    let map = LAST_FSYNC.get_or_init(|| Mutex::new(HashMap::new()));
    let now = Instant::now();
    let Ok(mut guard) = map.lock() else {
        return durable;
    };
    if guard.len() > 4096 {
        guard.retain(|_, t| now.duration_since(*t) < FSYNC_INTERVAL);
    }
    let due = durable
        || guard
            .get(page_dir)
            .is_none_or(|prev| now.duration_since(*prev) >= FSYNC_INTERVAL);
    if due {
        guard.insert(page_dir.to_path_buf(), now);
    }
    due
}

/// Nature d'un nœud dans l'arborescence du coffre.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    Notebook,
    Section,
    Page,
}

/// Nœud de l'arborescence du coffre (carnet, section ou page).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TreeNode {
    pub id: String,
    pub rel_path: String,
    pub name: String,
    pub title: String,
    pub kind: NodeKind,
    pub order: Option<i32>,
    pub icon: Option<String>,
    pub color: Option<String>,
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync: Option<bool>,
    pub effective_sync: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared_with: Vec<ShareEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<ShareAccess>,
    pub children: Vec<TreeNode>,
}

/// Page nouvellement créée avec son chemin relatif dans le coffre.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CreatedPage {
    pub rel_path: String,
    pub doc: PageDoc,
}

/// Gestionnaire d'un coffre Tabliau sur disque.
#[derive(Debug, Clone)]
pub struct Vault {
    root: PathBuf,
}

impl Vault {
    /// Ouvre un coffre existant ou l'initialise (`.tabliau/vault.toml`).
    pub fn open_or_init(root: impl AsRef<Path>) -> Result<Self> {
        let root = root.as_ref().to_path_buf();
        let tabliau_dir = root.join(".tabliau");
        fs::create_dir_all(&tabliau_dir)?;

        let meta_path = tabliau_dir.join("vault.toml");
        if !meta_path.exists() {
            let has_existing_content = fs::read_dir(&root)
                .ok()
                .into_iter()
                .flatten()
                .filter_map(|e| e.ok())
                .any(|e| {
                    e.file_name()
                        .to_str()
                        .is_some_and(|name| !name.starts_with('.'))
                });
            let meta = VaultMeta {
                schema_version: SCHEMA_VERSION,
                id: new_ulid(),
                auth_initialized: has_existing_content,
            };
            let toml_str = toml::to_string_pretty(&meta)?;
            write_atomic(&meta_path, toml_str.as_bytes())?;
        }

        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn index_db_path(&self) -> PathBuf {
        self.root.join(".tabliau").join("index.db")
    }

    pub fn read_vault_meta(&self) -> Result<VaultMeta> {
        let meta_path = self.root.join(".tabliau").join("vault.toml");
        if !meta_path.exists() {
            return Err(TabliauError::NotFound(meta_path.display().to_string()));
        }
        let raw = fs::read_to_string(meta_path)?;
        Ok(toml::from_str(&raw)?)
    }

    /// Marque durablement le coffre comme ayant déjà initialisé l'authentification dans `.tabliau/vault.toml`.
    pub fn mark_auth_initialized(&self) -> Result<()> {
        let meta_path = self.root.join(".tabliau").join("vault.toml");
        let mut meta = self.read_vault_meta().unwrap_or(VaultMeta {
            schema_version: SCHEMA_VERSION,
            id: new_ulid(),
            auth_initialized: false,
        });
        if !meta.auth_initialized {
            meta.auth_initialized = true;
            let toml_str = toml::to_string_pretty(&meta)?;
            write_atomic(&meta_path, toml_str.as_bytes())?;
        }
        Ok(())
    }

    /// Liste l'arborescence complète du coffre (profondeur illimitée).
    pub fn list_tree(&self) -> Result<Vec<TreeNode>> {
        self.scan_children(&self.root, "", 0, false, true)
    }

    fn scan_children(
        &self,
        dir: &Path,
        rel_prefix: &str,
        depth: usize,
        is_parent_page: bool,
        parent_sync: bool,
    ) -> Result<Vec<TreeNode>> {
        let mut nodes = Vec::new();
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || (is_parent_page && name == "assets") {
                continue;
            }
            let rel_path = if rel_prefix.is_empty() {
                name.clone()
            } else {
                format!("{rel_prefix}/{name}")
            };
            nodes.push(self.build_node(&entry.path(), &rel_path, &name, depth, parent_sync)?);
        }
        sort_nodes(&mut nodes);
        Ok(nodes)
    }

    fn build_node(
        &self,
        dir: &Path,
        rel_path: &str,
        name: &str,
        depth: usize,
        parent_sync: bool,
    ) -> Result<TreeNode> {
        let index_md_path = dir.join("index.md");
        let is_page = index_md_path.exists();
        let kind = if is_page {
            NodeKind::Page
        } else if depth == 0 {
            NodeKind::Notebook
        } else {
            NodeKind::Section
        };

        let meta = read_optional_node_meta(&dir.join("_node.toml"));
        let md_title = if is_page {
            read_markdown_title_fast(&index_md_path)
        } else {
            None
        };

        let title = md_title
            .or_else(|| meta.as_ref().and_then(|m| m.title.clone()))
            .unwrap_or_else(|| name.to_string());

        let sync = meta.as_ref().and_then(|m| m.sync);
        let effective_sync = sync.unwrap_or(parent_sync);
        let children = self.scan_children(dir, rel_path, depth + 1, is_page, effective_sync)?;
        let id = meta
            .as_ref()
            .map(|m| m.id.clone())
            .unwrap_or_else(|| rel_path.to_string());

        Ok(TreeNode {
            id,
            rel_path: rel_path.to_string(),
            name: name.to_string(),
            title,
            kind,
            order: meta.as_ref().and_then(|m| m.order),
            icon: meta.as_ref().and_then(|m| m.icon.clone()),
            color: meta.as_ref().and_then(|m| m.color.clone()),
            tags: meta.as_ref().map(|m| m.tags.clone()).unwrap_or_default(),
            sync,
            effective_sync,
            owner: meta.as_ref().and_then(|m| m.owner.clone()),
            shared_with: meta.map(|m| m.shared_with).unwrap_or_default(),
            access: Some(ShareAccess::Write),
            children,
        })
    }

    /// Crée un carnet (`parent_rel = None`) ou une section (`parent_rel = Some(...)`).
    pub fn create_container(&self, parent_rel: Option<&str>, title: &str) -> Result<TreeNode> {
        let parent_dir = match parent_rel {
            Some(rel) if !rel.trim().is_empty() => resolve_safe_node_path(&self.root, rel)?,
            _ => self.root.clone(),
        };
        if !parent_dir.exists() {
            return Err(TabliauError::NotFound(parent_dir.display().to_string()));
        }

        let clean_title = sanitize_title(title);
        let title_str = if clean_title.is_empty() {
            "Sans titre".to_string()
        } else {
            clean_title
        };
        let slug = unique_slug(&parent_dir, &title_str);
        let dir = parent_dir.join(&slug);
        fs::create_dir_all(&dir)?;

        let now = Utc::now();
        let meta = NodeMeta {
            id: new_ulid(),
            title: Some(title_str.clone()),
            order: None,
            icon: None,
            color: None,
            tags: Vec::new(),
            sync: None,
            owner: None,
            shared_with: Vec::new(),
            created_at: Some(now),
            updated_at: Some(now),
        };
        let toml_str = toml::to_string_pretty(&meta)?;
        write_atomic(&dir.join("_node.toml"), toml_str.as_bytes())?;

        let rel_path = match parent_rel {
            Some(rel) if !rel.is_empty() => format!("{rel}/{slug}"),
            _ => slug.clone(),
        };
        let kind = match parent_rel {
            Some(rel) if !rel.is_empty() => NodeKind::Section,
            _ => NodeKind::Notebook,
        };
        let effective_sync = is_node_synced_at(&self.root, &rel_path);

        Ok(TreeNode {
            id: meta.id,
            rel_path,
            name: slug,
            title: title_str,
            kind,
            order: None,
            icon: None,
            color: None,
            tags: Vec::new(),
            sync: None,
            effective_sync,
            owner: None,
            shared_with: Vec::new(),
            access: Some(ShareAccess::Write),
            children: Vec::new(),
        })
    }

    /// Crée une nouvelle page (ou sous-page) sous `parent_rel`.
    pub fn create_page(&self, parent_rel: &str, title: &str) -> Result<CreatedPage> {
        let parent_dir = if parent_rel.trim().is_empty() {
            self.root.clone()
        } else {
            resolve_safe_node_path(&self.root, parent_rel)?
        };
        if !parent_dir.exists() {
            return Err(TabliauError::NotFound(parent_dir.display().to_string()));
        }

        let clean_title = sanitize_title(title);
        let title_str = if clean_title.is_empty() {
            "Sans titre".to_string()
        } else {
            clean_title
        };
        let slug = unique_slug(&parent_dir, &title_str);
        let page_dir = parent_dir.join(&slug);
        fs::create_dir_all(&page_dir)?;

        let rel_path = if parent_rel.is_empty() {
            slug
        } else {
            format!("{parent_rel}/{slug}")
        };

        let now = Utc::now();
        let mut doc = PageDoc {
            meta: Some(NodeMeta {
                id: new_ulid(),
                title: Some(title_str.clone()),
                order: None,
                icon: None,
                color: None,
                tags: Vec::new(),
                sync: None,
                owner: None,
                shared_with: Vec::new(),
                created_at: Some(now),
                updated_at: Some(now),
            }),
            title: Some(title_str),
            canvas: CanvasDoc::default(),
            markdown_blocks: Default::default(),
        };

        self.save_page(&rel_path, &mut doc)?;

        Ok(CreatedPage { rel_path, doc })
    }

    /// Charge et réconcilie une page depuis le disque.
    pub fn load_page(&self, rel_path: &str) -> Result<PageDoc> {
        let page_dir = resolve_safe_node_path(&self.root, rel_path)?;
        let index_path = page_dir.join("index.md");
        if !index_path.exists() {
            return Err(TabliauError::NotFound(rel_path.to_string()));
        }

        let raw_md = fs::read_to_string(&index_path)?;
        let parsed = parse_index_md(&raw_md);

        let canvas_path = page_dir.join("canvas.json");
        let canvas = if canvas_path.exists() {
            match fs::read_to_string(&canvas_path) {
                Ok(raw_canvas) => match serde_json::from_str::<CanvasDoc>(&raw_canvas) {
                    Ok(c) => Some(c),
                    Err(e) => {
                        log_corrupt_once(&canvas_path, "canvas.json", &e.to_string());
                        None
                    }
                },
                Err(e) => {
                    log_corrupt_once(&canvas_path, "canvas.json", &e.to_string());
                    None
                }
            }
        } else {
            None
        };

        let meta = read_optional_node_meta(&page_dir.join("_node.toml"));

        Ok(reconcile_page(parsed, canvas, meta))
    }

    /// Sauvegarde atomiquement `_node.toml`, `index.md` et `canvas.json` (skip si inchangé).
    /// Retourne `Ok(true)` si au moins un fichier a été modifié sur disque.
    pub fn save_page(&self, rel_path: &str, doc: &mut PageDoc) -> Result<bool> {
        self.save_page_durable(rel_path, doc, false)
    }

    /// Variante de `save_page` permettant de forcer un `fsync` durable (`durable = true` à la fermeture, ou toutes les 10 min).
    pub fn save_page_durable(
        &self,
        rel_path: &str,
        doc: &mut PageDoc,
        durable: bool,
    ) -> Result<bool> {
        let page_dir = resolve_safe_node_path(&self.root, rel_path)?;
        fs::create_dir_all(&page_dir)?;

        let meta_path = page_dir.join("_node.toml");
        let existing_meta = read_node_meta_checked(&meta_path)?;

        if let Some(t) = doc.title.as_deref() {
            doc.title = Some(sanitize_title(t));
        }

        let md_str = serialize_index_md(doc);
        let md_path = page_dir.join("index.md");
        let md_changed = write_atomic_fast(&md_path, md_str.as_bytes())?;

        doc.canvas.schema_version = SCHEMA_VERSION;
        let canvas_bytes = serde_json::to_vec(&doc.canvas)?;
        let canvas_path = page_dir.join("canvas.json");
        let canvas_changed = write_atomic_fast(&canvas_path, &canvas_bytes)?;

        let now = Utc::now();
        let meta = doc.meta.get_or_insert_with(|| NodeMeta {
            id: new_ulid(),
            title: doc.title.clone(),
            order: None,
            icon: None,
            color: None,
            tags: Vec::new(),
            sync: None,
            owner: None,
            shared_with: Vec::new(),
            created_at: Some(now),
            updated_at: Some(now),
        });
        if doc.title.is_some() {
            meta.title = doc.title.clone();
        }

        let meta_differs = match &existing_meta {
            None => true,
            Some(prev) => {
                prev.id != meta.id
                    || prev.title != meta.title
                    || prev.order != meta.order
                    || prev.icon != meta.icon
                    || prev.color != meta.color
                    || prev.tags != meta.tags
                    || prev.sync != meta.sync
                    || prev.owner != meta.owner
                    || prev.shared_with != meta.shared_with
                    || prev.created_at != meta.created_at
            }
        };

        if md_changed || canvas_changed || meta_differs {
            let do_fsync = should_fsync_page(&page_dir, durable);
            if do_fsync {
                if md_changed {
                    write_atomic(&md_path, md_str.as_bytes())?;
                }
                if canvas_changed {
                    write_atomic(&canvas_path, &canvas_bytes)?;
                }
            }
            meta.updated_at = Some(now);
            let toml_str = toml::to_string_pretty(meta)?;
            if meta_differs || do_fsync {
                write_atomic(&meta_path, toml_str.as_bytes())?;
            } else {
                write_atomic_fast(&meta_path, toml_str.as_bytes())?;
            }
            return Ok(true);
        }

        if durable && should_fsync_page(&page_dir, true) {
            if md_path.exists() {
                if let Ok(f) = File::open(&md_path) {
                    let _ = f.sync_all();
                }
            }
            if canvas_path.exists() {
                if let Ok(f) = File::open(&canvas_path) {
                    let _ = f.sync_all();
                }
            }
        }

        Ok(false)
    }

    /// Lit les métadonnées `_node.toml` d'un nœud si présentes.
    pub fn load_node_meta(&self, rel_path: &str) -> Result<Option<NodeMeta>> {
        let dir = resolve_safe_node_path(&self.root, rel_path)?;
        Ok(read_optional_node_meta(&dir.join("_node.toml")))
    }

    /// Lit les métadonnées `_node.toml` en échouant explicitement si le fichier existe mais est corrompu.
    pub fn load_node_meta_checked(&self, rel_path: &str) -> Result<Option<NodeMeta>> {
        let dir = resolve_safe_node_path(&self.root, rel_path)?;
        read_node_meta_checked(&dir.join("_node.toml"))
    }

    /// Définit le drapeau de synchronisation sélective (`Some(true)`, `Some(false)` ou `None` hérité).
    pub fn set_node_sync(&self, rel_path: &str, sync: Option<bool>) -> Result<NodeMeta> {
        let dir = resolve_safe_node_path(&self.root, rel_path)?;
        if !dir.is_dir() {
            return Err(TabliauError::NotFound(rel_path.to_string()));
        }
        let now = Utc::now();
        let mut meta = read_optional_node_meta(&dir.join("_node.toml")).unwrap_or_else(|| NodeMeta {
            id: new_ulid(),
            title: None,
            order: None,
            icon: None,
            color: None,
            tags: Vec::new(),
            sync: None,
            owner: None,
            shared_with: Vec::new(),
            created_at: Some(now),
            updated_at: Some(now),
        });
        meta.sync = sync;
        meta.updated_at = Some(now);
        let toml_str = toml::to_string_pretty(&meta)?;
        write_atomic(&dir.join("_node.toml"), toml_str.as_bytes())?;
        Ok(meta)
    }

    /// Renomme le titre affiché d'un nœud (carnet, section ou page) sans casser ses liens relatifs.
    pub fn rename_node(&self, rel_path: &str, new_title: &str) -> Result<String> {
        let title = sanitize_title(new_title);
        if title.is_empty() {
            return Err(TabliauError::InvalidFormat(
                "le titre ne peut pas être vide".to_string(),
            ));
        }
        let dir = resolve_safe_node_path(&self.root, rel_path)?;
        if !dir.is_dir() {
            return Err(TabliauError::NotFound(rel_path.to_string()));
        }

        if dir.join("index.md").exists() {
            let mut doc = self.load_page(rel_path)?;
            doc.title = Some(title.to_string());
            self.save_page(rel_path, &mut doc)?;
        } else {
            let now = Utc::now();
            let mut meta =
                read_optional_node_meta(&dir.join("_node.toml")).unwrap_or_else(|| NodeMeta {
                    id: new_ulid(),
                    title: None,
                    order: None,
                    icon: None,
                    color: None,
                    tags: Vec::new(),
                    sync: None,
                    owner: None,
                    shared_with: Vec::new(),
                    created_at: Some(now),
                    updated_at: Some(now),
                });
            meta.title = Some(title.to_string());
            meta.updated_at = Some(now);
            let toml_str = toml::to_string_pretty(&meta)?;
            write_atomic(&dir.join("_node.toml"), toml_str.as_bytes())?;
        }
        Ok(rel_path.to_string())
    }

    /// Supprime un nœud et sa descendance, enregistre ses *tombstones* et retourne les pages supprimées.
    pub fn delete_node(&self, rel_path: &str) -> Result<Vec<String>> {
        let dir = resolve_safe_node_path(&self.root, rel_path)?;
        if !dir.is_dir() {
            return Err(TabliauError::NotFound(rel_path.to_string()));
        }

        let mut deleted_pages = Vec::new();
        let mut deleted_files = Vec::new();
        collect_node_entries(&dir, rel_path, &mut deleted_pages, &mut deleted_files)?;

        fs::remove_dir_all(&dir)?;
        record_tombstones(self, &deleted_files)?;
        Ok(deleted_pages)
    }

    /// Supprime les fichiers orphelins de `<page>/assets/` plus anciens que `min_age_secs`.
    pub fn gc_page_assets(&self, rel_path: &str, min_age_secs: u64) -> Result<usize> {
        let page_dir = resolve_safe_node_path(&self.root, rel_path)?;
        if !page_dir.join("index.md").exists() {
            return Ok(0);
        }
        let doc = self.load_page(rel_path)?;
        let mut referenced = HashSet::new();
        for block in doc.canvas.blocks.values() {
            match &block.kind {
                BlockKind::Image { asset, .. } => {
                    referenced.insert(asset.clone());
                }
                BlockKind::Bookmark {
                    favicon, thumbnail, ..
                } => {
                    if let Some(f) = favicon {
                        referenced.insert(f.clone());
                    }
                    if let Some(t) = thumbnail {
                        referenced.insert(t.clone());
                    }
                }
                BlockKind::Video {
                    asset, thumbnail, ..
                } => {
                    if let Some(a) = asset {
                        referenced.insert(a.clone());
                    }
                    if let Some(t) = thumbnail {
                        referenced.insert(t.clone());
                    }
                }
                BlockKind::Pdf {
                    asset, thumbnail, ..
                } => {
                    referenced.insert(asset.clone());
                    if let Some(t) = thumbnail {
                        referenced.insert(t.clone());
                    }
                }
                BlockKind::Text { .. } => {}
            }
        }

        let assets = list_assets(&page_dir)?;
        let now = SystemTime::now();
        let min_age = Duration::from_secs(min_age_secs);
        let combined_md = if assets.is_empty() || doc.markdown_blocks.is_empty() {
            String::new()
        } else {
            let total_len: usize = doc.markdown_blocks.values().map(|s| s.len() + 1).sum();
            let mut buf = String::with_capacity(total_len);
            for md in doc.markdown_blocks.values() {
                buf.push_str(md);
                buf.push('\n');
            }
            buf
        };
        let mut removed = Vec::new();

        for asset_rel in assets {
            if referenced.contains(&asset_rel)
                || (!combined_md.is_empty() && combined_md.contains(&asset_rel))
            {
                continue;
            }
            let disk_path = page_dir.join(&asset_rel);
            let is_old_enough = if min_age_secs == 0 {
                true
            } else {
                fs::metadata(&disk_path)
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|mtime| now.duration_since(mtime).ok())
                    .is_some_and(|age| age >= min_age)
            };
            if is_old_enough && fs::remove_file(&disk_path).is_ok() {
                removed.push(format!("{rel_path}/{asset_rel}"));
            }
        }

        let count = removed.len();
        if count > 0 {
            let _ = record_tombstones(self, &removed);
        }
        Ok(count)
    }

    /// Collecte les assets orphelins de toutes les pages du coffre.
    pub fn gc_all_assets(&self, min_age_secs: u64) -> Result<usize> {
        fn walk_nodes(vault: &Vault, nodes: &[TreeNode], min_age_secs: u64) -> Result<usize> {
            let mut total = 0usize;
            for node in nodes {
                if node.kind == NodeKind::Page {
                    total += vault.gc_page_assets(&node.rel_path, min_age_secs)?;
                }
                if !node.children.is_empty() {
                    total += walk_nodes(vault, &node.children, min_age_secs)?;
                }
            }
            Ok(total)
        }
        let tree = self.list_tree()?;
        walk_nodes(self, &tree, min_age_secs)
    }

    /// Définit la liste de partage (`shared_with`) d'un nœud.
    pub fn set_node_sharing(
        &self,
        rel_path: &str,
        shared_with: Vec<ShareEntry>,
    ) -> Result<NodeMeta> {
        let dir = resolve_safe_node_path(&self.root, rel_path)?;
        if !dir.is_dir() {
            return Err(TabliauError::NotFound(rel_path.to_string()));
        }
        let mut dedup: HashMap<String, ShareAccess> = HashMap::new();
        for entry in shared_with {
            let uname = entry.username.trim().to_ascii_lowercase();
            if uname.is_empty() {
                continue;
            }
            dedup
                .entry(uname)
                .and_modify(|prev| {
                    if entry.access == ShareAccess::Write {
                        *prev = ShareAccess::Write;
                    }
                })
                .or_insert(entry.access);
        }
        let mut normalized: Vec<ShareEntry> = dedup
            .into_iter()
            .map(|(username, access)| ShareEntry { username, access })
            .collect();
        normalized.sort_by(|a, b| a.username.cmp(&b.username));

        let now = Utc::now();
        let mut meta =
            read_optional_node_meta(&dir.join("_node.toml")).unwrap_or_else(|| NodeMeta {
                id: new_ulid(),
                title: None,
                order: None,
                icon: None,
                color: None,
                tags: Vec::new(),
                sync: None,
                owner: None,
                shared_with: Vec::new(),
                created_at: Some(now),
                updated_at: Some(now),
            });
        meta.shared_with = normalized;
        meta.updated_at = Some(now);
        let toml_str = toml::to_string_pretty(&meta)?;
        write_atomic(&dir.join("_node.toml"), toml_str.as_bytes())?;
        Ok(meta)
    }

    /// Indique si au moins un nœud du coffre porte des métadonnées d'ACL (`owner` ou `shared_with`).
    pub fn has_acl_metadata(&self) -> bool {
        const MAX_WALK_DEPTH: usize = 64;
        fn walk_dir(dir: &Path, depth: usize) -> bool {
            if depth > MAX_WALK_DEPTH {
                return false;
            }
            let Ok(entries) = fs::read_dir(dir) else {
                return false;
            };
            for entry in entries.flatten() {
                let Ok(ft) = entry.file_type() else {
                    continue;
                };
                if ft.is_symlink() || !ft.is_dir() {
                    continue;
                }
                let path = entry.path();
                let name = entry.file_name();
                let name_str = name.to_string_lossy();
                if name_str.starts_with('.') || name_str == "assets" {
                    continue;
                }
                if let Some(meta) = read_optional_node_meta(&path.join("_node.toml")) {
                    if meta.owner.is_some() || !meta.shared_with.is_empty() {
                        return true;
                    }
                }
                if walk_dir(&path, depth + 1) {
                    return true;
                }
            }
            false
        }
        walk_dir(&self.root, 0)
    }

    /// Retire toutes les références ACL (`owner` et `shared_with`) d'un utilisateur supprimé.
    pub fn purge_user_references(&self, username: &str) -> Result<usize> {
        const MAX_WALK_DEPTH: usize = 64;
        let target = username.trim().to_ascii_lowercase();
        if target.is_empty() {
            return Ok(0);
        }
        fn walk_dir(dir: &Path, target: &str, depth: usize) -> Result<usize> {
            if depth > MAX_WALK_DEPTH {
                return Ok(0);
            }
            let mut updated = 0usize;
            for entry in fs::read_dir(dir)? {
                let entry = entry?;
                let ft = entry.file_type()?;
                if ft.is_symlink() || !ft.is_dir() {
                    continue;
                }
                let path = entry.path();
                let name = entry.file_name();
                let name_str = name.to_string_lossy();
                if name_str.starts_with('.') || name_str == "assets" {
                    continue;
                }
                let meta_path = path.join("_node.toml");
                if let Some(mut meta) = read_optional_node_meta(&meta_path) {
                    let mut changed = false;
                    if meta
                        .owner
                        .as_deref()
                        .is_some_and(|o| o.eq_ignore_ascii_case(target))
                    {
                        meta.owner = None;
                        changed = true;
                    }
                    let before = meta.shared_with.len();
                    meta.shared_with
                        .retain(|s| !s.username.eq_ignore_ascii_case(target));
                    if meta.shared_with.len() != before {
                        changed = true;
                    }
                    if changed {
                        meta.updated_at = Some(Utc::now());
                        let toml_str = toml::to_string_pretty(&meta)?;
                        write_atomic(&meta_path, toml_str.as_bytes())?;
                        updated += 1;
                    }
                }
                updated += walk_dir(&path, target, depth + 1)?;
            }
            Ok(updated)
        }
        walk_dir(&self.root, &target, 0)
    }

    /// Définit le propriétaire (`owner`) d'un nœud.
    pub fn set_node_owner(&self, rel_path: &str, owner: &str) -> Result<()> {
        let dir = resolve_safe_node_path(&self.root, rel_path)?;
        if !dir.is_dir() {
            return Err(TabliauError::NotFound(rel_path.to_string()));
        }
        let now = Utc::now();
        let mut meta =
            read_optional_node_meta(&dir.join("_node.toml")).unwrap_or_else(|| NodeMeta {
                id: new_ulid(),
                title: None,
                order: None,
                icon: None,
                color: None,
                tags: Vec::new(),
                sync: None,
                owner: None,
                shared_with: Vec::new(),
                created_at: Some(now),
                updated_at: Some(now),
            });
        meta.owner = Some(owner.trim().to_ascii_lowercase());
        meta.updated_at = Some(now);
        let toml_str = toml::to_string_pretty(&meta)?;
        write_atomic(&dir.join("_node.toml"), toml_str.as_bytes())?;
        Ok(())
    }

    /// Indique si `username` est propriétaire du nœud ou d'un de ses ancêtres.
    pub fn is_node_owner(&self, rel_path: &str, username: &str) -> bool {
        let uname = username.trim().to_ascii_lowercase();
        if uname.is_empty() {
            return false;
        }
        let Ok(resolved) = resolve_safe_node_path(&self.root, rel_path) else {
            return false;
        };
        let mut cur = self.root.clone();
        for comp in Path::new(rel_path).components() {
            if let Component::Normal(part) = comp {
                cur.push(part);
                if cur.is_dir() {
                    if let Some(meta) = read_optional_node_meta(&cur.join("_node.toml")) {
                        if meta.owner.as_deref() == Some(uname.as_str()) {
                            return true;
                        }
                    }
                }
            }
            if cur == resolved {
                break;
            }
        }
        false
    }

    /// Calcule l'accès effectif d'un utilisateur sur un nœud (hérité des ancêtres).
    pub fn effective_access(
        &self,
        rel_path: &str,
        username: &str,
        is_admin: bool,
    ) -> Option<ShareAccess> {
        if is_admin {
            return Some(ShareAccess::Write);
        }
        let uname = username.trim().to_ascii_lowercase();
        if uname.is_empty() {
            return None;
        }
        let Ok(resolved) = resolve_safe_node_path(&self.root, rel_path) else {
            return None;
        };
        let mut cur = self.root.clone();
        let mut best: Option<ShareAccess> = None;
        for comp in Path::new(rel_path).components() {
            if let Component::Normal(part) = comp {
                cur.push(part);
                if cur.is_dir() {
                    if let Some(meta) = read_optional_node_meta(&cur.join("_node.toml")) {
                        if meta.owner.as_deref() == Some(uname.as_str()) {
                            return Some(ShareAccess::Write);
                        }
                        if let Some(entry) = meta.shared_with.iter().find(|e| e.username == uname) {
                            best = match (best, entry.access) {
                                (Some(ShareAccess::Write), _) | (_, ShareAccess::Write) => {
                                    Some(ShareAccess::Write)
                                }
                                _ => Some(ShareAccess::Read),
                            };
                        }
                    }
                }
            }
            if cur == resolved {
                break;
            }
        }
        best
    }

    /// Liste l'arborescence filtrée pour un utilisateur donné.
    pub fn list_tree_for_user(&self, username: &str, is_admin: bool) -> Result<Vec<TreeNode>> {
        let tree = self.list_tree()?;
        if is_admin {
            return Ok(tree);
        }
        let uname = username.trim().to_ascii_lowercase();
        Ok(filter_tree_for_user(tree, &uname, None))
    }

    /// Stocke un asset dédupliqué dans `<page>/assets/` et retourne son chemin relatif.
    pub fn store_page_asset(
        &self,
        rel_path: &str,
        bytes: &[u8],
        ext: &str,
        prefix: Option<&str>,
    ) -> Result<String> {
        let page_dir = resolve_safe_node_path(&self.root, rel_path)?;
        if !page_dir.join("index.md").exists() {
            return Err(TabliauError::NotFound(rel_path.to_string()));
        }
        store_asset(&page_dir, bytes, ext, prefix)
    }

    /// Stocke un asset depuis un fichier temporaire sur disque sans le recharger en RAM.
    pub fn store_page_asset_from_file(
        &self,
        rel_path: &str,
        tmp_file: &Path,
        sha256_hex: &str,
        ext: &str,
        prefix: Option<&str>,
    ) -> Result<String> {
        let page_dir = resolve_safe_node_path(&self.root, rel_path)?;
        if !page_dir.join("index.md").exists() {
            let _ = fs::remove_file(tmp_file);
            return Err(TabliauError::NotFound(rel_path.to_string()));
        }
        store_asset_from_file(&page_dir, tmp_file, sha256_hex, ext, prefix)
    }

    /// Résout le chemin sur disque d'un asset stocké dans `<page>/assets/` en vérifiant sa sûreté.
    pub fn resolve_page_asset_path(&self, rel_path: &str, asset_rel: &str) -> Result<PathBuf> {
        if !asset_rel.starts_with("assets/") {
            return Err(TabliauError::InvalidPath(asset_rel.to_string()));
        }
        let page_dir = resolve_safe_node_path(&self.root, rel_path)?;
        let target = resolve_safe_rel_path(&page_dir, asset_rel)?;
        if !target.is_file() {
            return Err(TabliauError::NotFound(asset_rel.to_string()));
        }
        Ok(target)
    }

    /// Lit un asset stocké dans `<page>/assets/` en vérifiant la sûreté du chemin.
    pub fn read_page_asset(&self, rel_path: &str, asset_rel: &str) -> Result<Vec<u8>> {
        let target = self.resolve_page_asset_path(rel_path, asset_rel)?;
        Ok(fs::read(target)?)
    }

    /// Initialise un carnet et une page d'accueil si le coffre est vide.
    pub fn ensure_starter_content(&self, index: &mut SearchIndex) -> Result<()> {
        if !self.list_tree()?.is_empty() {
            return Ok(());
        }

        let nb = self.create_container(None, "Bienvenue")?;
        let mut page = self.create_page(&nb.rel_path, "Première toile")?;
        let bid = new_block_id();
        page.doc.canvas.blocks.insert(
            bid.clone(),
            CanvasBlock {
                x: 80.0,
                y: 80.0,
                w: 520.0,
                h: None,
                z: 1,
                kind: BlockKind::Text { bg: None },
            },
        );
        page.doc.markdown_blocks.insert(
            bid,
            "## Bienvenue dans Tabliau\n\n- **Double-cliquez** sur la toile pour créer un bloc texte.\n- **Collez** (`Ctrl+V`) ou **déposez** une image directement sur la toile.\n- **Glissez** les poignées pour déplacer ou redimensionner vos blocs."
                .to_string(),
        );
        self.save_page(&page.rel_path, &mut page.doc)?;
        index.upsert_page(&page.rel_path, &page.doc)?;
        Ok(())
    }
}

/// Retourne le chemin par défaut du coffre (`TABLIAU_VAULT` ou répertoire local XDG/OS).
pub fn default_vault_path() -> PathBuf {
    if let Ok(custom) = std::env::var("TABLIAU_VAULT") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    if let Some(dirs) = directories::ProjectDirs::from("dev", "tabliau", "Tabliau") {
        return dirs.data_local_dir().join("vault");
    }
    PathBuf::from("./tabliau-vault")
}

fn merge_access(a: Option<ShareAccess>, b: Option<ShareAccess>) -> Option<ShareAccess> {
    match (a, b) {
        (Some(ShareAccess::Write), _) | (_, Some(ShareAccess::Write)) => Some(ShareAccess::Write),
        (Some(ShareAccess::Read), _) | (_, Some(ShareAccess::Read)) => Some(ShareAccess::Read),
        (None, None) => None,
    }
}

pub fn filter_tree_for_user(
    nodes: Vec<TreeNode>,
    username: &str,
    inherited: Option<ShareAccess>,
) -> Vec<TreeNode> {
    let mut out = Vec::new();
    for mut node in nodes {
        let direct = if node.owner.as_deref() == Some(username) {
            Some(ShareAccess::Write)
        } else {
            node.shared_with
                .iter()
                .find(|e| e.username == username)
                .map(|e| e.access)
        };
        let effective = merge_access(inherited, direct);
        let filtered_children = filter_tree_for_user(node.children, username, effective);
        if effective.is_some() || !filtered_children.is_empty() {
            node.access = Some(effective.unwrap_or(ShareAccess::Read));
            node.children = filtered_children;
            out.push(node);
        }
    }
    out
}

fn collect_node_entries(
    dir: &Path,
    rel_prefix: &str,
    pages: &mut Vec<String>,
    files: &mut Vec<String>,
) -> Result<()> {
    if dir.join("index.md").exists() {
        pages.push(rel_prefix.to_string());
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let rel = format!("{rel_prefix}/{name}");
        let path = entry.path();
        let meta = entry.metadata()?;
        if meta.is_dir() {
            collect_node_entries(&path, &rel, pages, files)?;
        } else if meta.is_file() {
            files.push(rel);
        }
    }
    Ok(())
}

fn read_markdown_title_fast(path: &Path) -> Option<String> {
    let file = File::open(path).ok()?;
    let mut reader = BufReader::new(file);
    let mut line = String::new();
    for _ in 0..8 {
        line.clear();
        let read = reader.read_line(&mut line).ok()?;
        if read == 0 {
            break;
        }
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        if let Some(rest) = t.strip_prefix("# ") {
            let candidate = rest.trim();
            if !candidate.is_empty() {
                return Some(candidate.to_string());
            }
        }
        break;
    }
    None
}

pub(crate) fn read_node_meta_checked(path: &Path) -> Result<Option<NodeMeta>> {
    if !path.exists() {
        return Ok(None);
    }
    let raw = fs::read_to_string(path)?;
    let meta: NodeMeta = toml::from_str(&raw).map_err(|e| {
        eprintln!("tabliau: _node.toml corrompu ({}): {e}", path.display());
        TabliauError::InvalidFormat("métadonnées _node.toml corrompues pour ce nœud".to_string())
    })?;
    Ok(Some(meta))
}

pub(crate) fn read_optional_node_meta(path: &Path) -> Option<NodeMeta> {
    if !path.exists() {
        return None;
    }
    match fs::read_to_string(path) {
        Ok(raw) => match toml::from_str(&raw) {
            Ok(meta) => Some(meta),
            Err(e) => {
                log_corrupt_once(path, "_node.toml", &e.to_string());
                None
            }
        },
        Err(e) => {
            log_corrupt_once(path, "_node.toml", &e.to_string());
            None
        }
    }
}

fn unique_slug(parent: &Path, title: &str) -> String {
    let base = slugify(title);
    if !parent.join(&base).exists() {
        return base;
    }
    let mut idx = 2;
    loop {
        let candidate = format!("{base}-{idx}");
        if !parent.join(&candidate).exists() {
            return candidate;
        }
        idx += 1;
    }
}

fn sort_nodes(nodes: &mut [TreeNode]) {
    nodes.sort_by_cached_key(|n| {
        (
            n.order.unwrap_or(i32::MAX),
            n.title.to_lowercase(),
            n.name.to_lowercase(),
        )
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{new_block_id, BlockKind, CanvasBlock};
    use tempfile::tempdir;

    #[test]
    fn unlimited_nesting_and_page_crud() {
        let tmp = tempdir().unwrap();
        let vault = Vault::open_or_init(tmp.path()).unwrap();
        let meta = vault.read_vault_meta().unwrap();
        assert_eq!(meta.schema_version, SCHEMA_VERSION);

        let nb = vault.create_container(None, "Travail").unwrap();
        let sec = vault
            .create_container(Some(&nb.rel_path), "Architecture")
            .unwrap();
        let mut p1 = vault.create_page(&sec.rel_path, "Vue d'ensemble").unwrap();

        let bid = new_block_id();
        p1.doc.canvas.blocks.insert(
            bid.clone(),
            CanvasBlock {
                x: 80.0,
                y: 100.0,
                w: 460.0,
                h: None,
                z: 1,
                kind: BlockKind::Text { bg: None },
            },
        );
        p1.doc
            .markdown_blocks
            .insert(bid.clone(), "Contenu initial".to_string());
        vault.save_page(&p1.rel_path, &mut p1.doc).unwrap();

        // Sous-page et sous-sous-page sans limite de profondeur
        let sub1 = vault.create_page(&p1.rel_path, "Détails réseau").unwrap();
        let sub2 = vault.create_page(&sub1.rel_path, "Protocoles").unwrap();

        // Asset stocké sur la page racine (ignoré par l'arborescence)
        let asset_rel = vault
            .store_page_asset(&p1.rel_path, b"png-bytes", "png", None)
            .unwrap();
        assert!(asset_rel.starts_with("assets/"));

        let loaded = vault.load_page(&p1.rel_path).unwrap();
        assert_eq!(loaded.markdown_blocks.get(&bid).unwrap(), "Contenu initial");

        let tree = vault.list_tree().unwrap();
        assert_eq!(tree.len(), 1);
        assert_eq!(tree[0].kind, NodeKind::Notebook);
        assert_eq!(tree[0].children[0].kind, NodeKind::Section);
        let page_node = &tree[0].children[0].children[0];
        assert_eq!(page_node.kind, NodeKind::Page);
        assert_eq!(page_node.children.len(), 1);
        assert_eq!(page_node.children[0].rel_path, sub1.rel_path);
        assert_eq!(page_node.children[0].children[0].rel_path, sub2.rel_path);
    }

    #[test]
    fn rejects_path_traversal() {
        let tmp = tempdir().unwrap();
        let vault = Vault::open_or_init(tmp.path()).unwrap();
        assert!(vault.load_page("../outside").is_err());
    }

    #[test]
    fn read_page_asset_validates_path() {
        let tmp = tempdir().unwrap();
        let vault = Vault::open_or_init(tmp.path()).unwrap();
        let nb = vault.create_container(None, "Notes").unwrap();
        let page = vault.create_page(&nb.rel_path, "Images").unwrap();
        let asset_rel = vault
            .store_page_asset(&page.rel_path, b"hello-img", "png", None)
            .unwrap();

        let bytes = vault.read_page_asset(&page.rel_path, &asset_rel).unwrap();
        assert_eq!(bytes, b"hello-img");
        assert!(vault
            .read_page_asset(&page.rel_path, "assets/../../secret")
            .is_err());
        assert!(vault
            .read_page_asset(&page.rel_path, "index.md")
            .is_err());
    }

    #[test]
    fn save_page_updates_node_meta_title_and_tree() {
        let tmp = tempdir().unwrap();
        let vault = Vault::open_or_init(tmp.path()).unwrap();
        let nb = vault.create_container(None, "Notes").unwrap();
        let mut page = vault.create_page(&nb.rel_path, "Ancien titre").unwrap();

        page.doc.title = Some("Nouveau titre".to_string());
        vault.save_page(&page.rel_path, &mut page.doc).unwrap();

        let tree = vault.list_tree().unwrap();
        assert_eq!(tree[0].children[0].title, "Nouveau titre");
    }

    #[test]
    fn rejects_empty_and_hidden_node_paths_and_tolerates_corrupted_toml() {
        let tmp = tempdir().unwrap();
        let vault = Vault::open_or_init(tmp.path()).unwrap();
        let mut empty_doc = PageDoc {
            meta: None,
            title: Some("X".to_string()),
            canvas: CanvasDoc::default(),
            markdown_blocks: Default::default(),
        };
        assert!(vault.save_page("", &mut empty_doc).is_err());
        assert!(vault.save_page(".tabliau", &mut empty_doc).is_err());

        let nb = vault.create_container(None, "Notes").unwrap();
        let corrupted_path = tmp.path().join(&nb.rel_path).join("_node.toml");
        fs::write(&corrupted_path, "not = [valid toml").unwrap();
        let tree = vault.list_tree().unwrap();
        assert_eq!(tree.len(), 1);
        assert_eq!(tree[0].rel_path, nb.rel_path);
    }

    #[test]
    fn set_node_sync_rename_delete_and_gc_assets() {
        let tmp = tempdir().unwrap();
        let vault = Vault::open_or_init(tmp.path()).unwrap();
        let nb = vault.create_container(None, "Carnet").unwrap();
        let mut page = vault.create_page(&nb.rel_path, "Page test").unwrap();
        let orphan = vault
            .store_page_asset(&page.rel_path, b"unused-bytes", "png", None)
            .unwrap();
        let kept = vault
            .store_page_asset(&page.rel_path, b"used-bytes", "png", None)
            .unwrap();
        page.doc.canvas.blocks.insert(
            "b_img".to_string(),
            CanvasBlock {
                x: 0.0,
                y: 0.0,
                w: 200.0,
                h: Some(100.0),
                z: 1,
                kind: BlockKind::Image {
                    asset: kept.clone(),
                    alt: None,
                    caption: None,
                },
            },
        );
        vault.save_page(&page.rel_path, &mut page.doc).unwrap();
        assert_eq!(vault.gc_page_assets(&page.rel_path, 0).unwrap(), 1);
        assert!(!tmp.path().join(&page.rel_path).join(&orphan).exists());
        assert!(tmp.path().join(&page.rel_path).join(&kept).exists());

        vault.set_node_sync(&nb.rel_path, Some(false)).unwrap();
        vault.rename_node(&page.rel_path, "Page renommée").unwrap();
        let tree = vault.list_tree().unwrap();
        assert!(!tree[0].effective_sync);
        assert!(!tree[0].children[0].effective_sync);
        assert_eq!(tree[0].children[0].title, "Page renommée");

        let deleted_pages = vault.delete_node(&nb.rel_path).unwrap();
        assert_eq!(deleted_pages, vec![page.rel_path]);
        assert!(vault.list_tree().unwrap().is_empty());
    }

    #[test]
    fn node_sharing_inheritance_and_tree_filtering() {
        let tmp = tempdir().unwrap();
        let vault = Vault::open_or_init(tmp.path()).unwrap();
        let nb_priv = vault.create_container(None, "Privé").unwrap();
        let page_priv = vault.create_page(&nb_priv.rel_path, "Secret").unwrap();

        let nb_shared = vault.create_container(None, "Partage").unwrap();
        let page_shared = vault.create_page(&nb_shared.rel_path, "Note").unwrap();
        vault
            .set_node_sharing(
                &nb_shared.rel_path,
                vec![ShareEntry {
                    username: "Alice".to_string(),
                    access: ShareAccess::Read,
                }],
            )
            .unwrap();

        assert_eq!(
            vault.effective_access(&page_priv.rel_path, "alice", false),
            None
        );
        assert_eq!(
            vault.effective_access(&page_shared.rel_path, "alice", false),
            Some(ShareAccess::Read)
        );

        let alice_tree = vault.list_tree_for_user("alice", false).unwrap();
        assert_eq!(alice_tree.len(), 1);
        assert_eq!(alice_tree[0].rel_path, nb_shared.rel_path);
        assert_eq!(alice_tree[0].children.len(), 1);
    }

    #[test]
    fn gc_all_assets_cleans_orphans_across_pages() {
        let tmp = tempdir().unwrap();
        let vault = Vault::open_or_init(tmp.path()).unwrap();
        let nb = vault.create_container(None, "Notes").unwrap();
        let p1 = vault.create_page(&nb.rel_path, "Page 1").unwrap();
        let p2 = vault.create_page(&nb.rel_path, "Page 2").unwrap();
        vault
            .store_page_asset(&p1.rel_path, b"orphan-1", "png", None)
            .unwrap();
        vault
            .store_page_asset(&p2.rel_path, b"orphan-2", "pdf", None)
            .unwrap();

        let removed = vault.gc_all_assets(0).unwrap();
        assert_eq!(removed, 2);
        assert_eq!(vault.gc_all_assets(0).unwrap(), 0);
    }

    #[test]
    fn save_page_refuses_corrupted_node_toml() {
        let tmp = tempdir().unwrap();
        let vault = Vault::open_or_init(tmp.path()).unwrap();
        let nb = vault.create_container(None, "Notes").unwrap();
        let mut created = vault.create_page(&nb.rel_path, "Page").unwrap();
        vault
            .set_node_sharing(
                &created.rel_path,
                vec![ShareEntry {
                    username: "alice".to_string(),
                    access: ShareAccess::Write,
                }],
            )
            .unwrap();

        let meta_path = vault.root().join(&created.rel_path).join("_node.toml");
        fs::write(&meta_path, "not = [valid toml").unwrap();

        assert!(vault.load_node_meta_checked(&created.rel_path).is_err());
        assert!(vault.save_page(&created.rel_path, &mut created.doc).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn acl_walkers_ignore_symlink_loops() {
        let tmp = tempdir().unwrap();
        let vault = Vault::open_or_init(tmp.path()).unwrap();
        let nb = vault.create_container(None, "Notes").unwrap();
        std::os::unix::fs::symlink(vault.root(), vault.root().join(&nb.rel_path).join("loop"))
            .unwrap();

        assert!(!vault.has_acl_metadata());
        assert_eq!(vault.purge_user_references("alice").unwrap(), 0);
    }
}
