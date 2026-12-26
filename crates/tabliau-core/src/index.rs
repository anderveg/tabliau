use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::time::UNIX_EPOCH;

use rusqlite::{params, Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::Result;
use crate::model::{BlockKind, PageDoc};
use crate::vault::{NodeKind, TreeNode, Vault};

/// Résultat d'une recherche plein texte dans l'index SQLite FTS5.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SearchHit {
    pub rel_path: String,
    pub node_id: String,
    pub title: String,
    pub snippet: String,
    pub rank: f64,
}

/// Lecteur SQLite FTS5 en lecture seule (WAL) pour ne pas bloquer les écritures.
pub struct SearchIndexReader {
    conn: Connection,
}

impl SearchIndexReader {
    /// Recherche plein texte tolérante aux accents et à la ponctuation.
    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<SearchHit>> {
        search_with_offset_conn(&self.conn, query, limit, 0)
    }

    /// Recherche plein texte paginée (`LIMIT` + `OFFSET`).
    pub fn search_with_offset(
        &self,
        query: &str,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<SearchHit>> {
        search_with_offset_conn(&self.conn, query, limit, offset)
    }

    /// Recherche plein texte filtrée par utilisateur directement en SQLite (`JOIN page_readers`).
    pub fn search_for_user(
        &self,
        query: &str,
        username: &str,
        limit: usize,
    ) -> Result<Vec<SearchHit>> {
        search_for_user_conn(&self.conn, query, username, limit)
    }
}

/// Index SQLite FTS5 reconstructible à la volée depuis les fichiers sur disque.
pub struct SearchIndex {
    conn: Connection,
}

impl SearchIndex {
    /// Ouvre une connexion de lecture seule dédiée (mode WAL).
    pub fn open_reader(db_path: &Path) -> Result<SearchIndexReader> {
        let conn = Connection::open_with_flags(
            db_path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.execute_batch(
            "PRAGMA busy_timeout = 5000;
             PRAGMA query_only = ON;",
        )?;
        Ok(SearchIndexReader { conn })
    }
    /// Ouvre ou crée la base SQLite FTS5 à `db_path`.
    pub fn open(db_path: &Path) -> Result<Self> {
        if let Some(parent) = db_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(db_path)?;
        conn.execute_batch(
            "PRAGMA busy_timeout = 5000;
             PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             CREATE TABLE IF NOT EXISTS pages (
                 rel_path TEXT PRIMARY KEY,
                 node_id TEXT NOT NULL,
                 title TEXT NOT NULL,
                 updated_at TEXT
             );
             CREATE TABLE IF NOT EXISTS index_meta (
                 key TEXT PRIMARY KEY,
                 value TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS page_readers (
                 rel_path TEXT NOT NULL,
                 username TEXT NOT NULL,
                 PRIMARY KEY (username, rel_path)
             );
             CREATE INDEX IF NOT EXISTS idx_page_readers_path ON page_readers(rel_path);
             CREATE VIRTUAL TABLE IF NOT EXISTS pages_fts USING fts5(
                 rel_path UNINDEXED,
                 title,
                 body,
                 tags,
                 tokenize = 'unicode61 remove_diacritics 2'
             );",
        )?;
        Ok(Self { conn })
    }

    /// Reconstruit intégralement l'index depuis l'arborescence du coffre sur disque (en flux page par page).
    pub fn rebuild(&mut self, vault: &Vault) -> Result<usize> {
        let tree = vault.list_tree()?;
        let mut page_entries = Vec::new();
        let inherited = HashSet::new();
        collect_page_entries(&tree, &inherited, &mut page_entries);

        let fingerprint = compute_vault_fingerprint(vault).unwrap_or_default();
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM pages", [])?;
        tx.execute("DELETE FROM pages_fts", [])?;
        tx.execute("DELETE FROM page_readers", [])?;

        let mut indexed = 0usize;
        for (rel_path, readers) in page_entries {
            match vault.load_page(&rel_path) {
                Ok(doc) => {
                    insert_page_in_tx(&tx, &rel_path, &doc)?;
                    for uname in readers {
                        tx.execute(
                            "INSERT OR IGNORE INTO page_readers (rel_path, username) VALUES (?1, ?2)",
                            params![rel_path, uname],
                        )?;
                    }
                    indexed += 1;
                }
                Err(e) => {
                    eprintln!("tabliau: page ignorée lors de l'indexation ({rel_path}): {e}");
                }
            }
        }

        tx.execute(
            "INSERT OR REPLACE INTO index_meta (key, value) VALUES ('vault_fingerprint', ?1)",
            params![fingerprint],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO index_meta (key, value) VALUES ('schema', 'v2')",
            [],
        )?;

        tx.commit()?;
        Ok(indexed)
    }

    /// Reconstruit l'index uniquement si l'empreinte du coffre sur disque a changé depuis le dernier rebuild.
    pub fn sync_if_needed(&mut self, vault: &Vault) -> Result<bool> {
        let schema_ok: bool = self
            .conn
            .query_row(
                "SELECT value = 'v2' FROM index_meta WHERE key = 'schema'",
                [],
                |row| row.get(0),
            )
            .unwrap_or(false);
        if schema_ok {
            let stored: Option<String> = self
                .conn
                .query_row(
                    "SELECT value FROM index_meta WHERE key = 'vault_fingerprint'",
                    [],
                    |row| row.get(0),
                )
                .ok();
            if let Some(prev) = stored {
                if let Ok(current) = compute_vault_fingerprint(vault) {
                    if prev == current {
                        return Ok(false);
                    }
                }
            }
        }
        self.rebuild(vault)?;
        Ok(true)
    }

    /// Collecte les entrées ACL par page depuis le coffre (sans verrou SQLite).
    pub fn collect_acl_entries(vault: &Vault) -> Result<Vec<(String, HashSet<String>)>> {
        let tree = vault.list_tree()?;
        let mut page_entries = Vec::new();
        let inherited = HashSet::new();
        collect_page_entries(&tree, &inherited, &mut page_entries);
        Ok(page_entries)
    }

    /// Applique une table `page_readers` précalculée dans SQLite sans toucher à `vault_fingerprint`.
    pub fn apply_acl_entries(&mut self, page_entries: &[(String, HashSet<String>)]) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM page_readers", [])?;
        for (rel_path, readers) in page_entries {
            for uname in readers {
                tx.execute(
                    "INSERT OR IGNORE INTO page_readers (rel_path, username) VALUES (?1, ?2)",
                    params![rel_path, uname],
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Met à jour la table `page_readers` depuis l'arborescence sans relire les `index.md` ni modifier `vault_fingerprint`.
    pub fn refresh_acl(&mut self, vault: &Vault) -> Result<()> {
        let page_entries = Self::collect_acl_entries(vault)?;
        self.apply_acl_entries(&page_entries)
    }

    /// Met à jour ou insère une page unique dans l'index (met à jour les lecteurs directs de la page).
    pub fn upsert_page(&mut self, rel_path: &str, doc: &PageDoc) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM pages WHERE rel_path = ?1", params![rel_path])?;
        tx.execute(
            "DELETE FROM pages_fts WHERE rel_path = ?1",
            params![rel_path],
        )?;
        tx.execute(
            "DELETE FROM page_readers WHERE rel_path = ?1",
            params![rel_path],
        )?;
        insert_page_in_tx(&tx, rel_path, doc)?;
        if let Some(meta) = &doc.meta {
            if let Some(owner) = meta.owner.as_deref() {
                let clean = owner.trim().to_ascii_lowercase();
                if !clean.is_empty() {
                    tx.execute(
                        "INSERT OR IGNORE INTO page_readers (rel_path, username) VALUES (?1, ?2)",
                        params![rel_path, clean],
                    )?;
                }
            }
            for entry in &meta.shared_with {
                let clean = entry.username.trim().to_ascii_lowercase();
                if !clean.is_empty() {
                    tx.execute(
                        "INSERT OR IGNORE INTO page_readers (rel_path, username) VALUES (?1, ?2)",
                        params![rel_path, clean],
                    )?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Supprime une page de l'index.
    pub fn remove_page(&mut self, rel_path: &str) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM pages WHERE rel_path = ?1", params![rel_path])?;
        tx.execute(
            "DELETE FROM pages_fts WHERE rel_path = ?1",
            params![rel_path],
        )?;
        tx.execute(
            "DELETE FROM page_readers WHERE rel_path = ?1",
            params![rel_path],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Recherche plein texte filtrée par utilisateur directement en SQLite (`JOIN page_readers`).
    pub fn search_for_user(
        &self,
        query: &str,
        username: &str,
        limit: usize,
    ) -> Result<Vec<SearchHit>> {
        search_for_user_conn(&self.conn, query, username, limit)
    }

    /// Recherche plein texte tolérante aux accents et à la ponctuation.
    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<SearchHit>> {
        self.search_with_offset(query, limit, 0)
    }

    /// Recherche plein texte paginée (`LIMIT` + `OFFSET`).
    pub fn search_with_offset(
        &self,
        query: &str,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<SearchHit>> {
        search_with_offset_conn(&self.conn, query, limit, offset)
    }
}

fn search_for_user_conn(
    conn: &Connection,
    query: &str,
    username: &str,
    limit: usize,
) -> Result<Vec<SearchHit>> {
    let Some(fts_query) = build_fts_query(query) else {
        return Ok(Vec::new());
    };
    let uname = username.trim().to_ascii_lowercase();
    if uname.is_empty() {
        return Ok(Vec::new());
    }
    let limit = i64::try_from(limit.clamp(1, 5000)).unwrap_or(50);

    let mut stmt = conn.prepare(
        "SELECT
             pages_fts.rel_path,
             COALESCE(pages.node_id, pages_fts.rel_path),
             pages_fts.title,
             snippet(pages_fts, 2, '[', ']', '…', 16),
             bm25(pages_fts)
         FROM pages_fts
         INNER JOIN page_readers ON page_readers.rel_path = pages_fts.rel_path
             AND page_readers.username = ?2
         LEFT JOIN pages ON pages.rel_path = pages_fts.rel_path
         WHERE pages_fts MATCH ?1
         ORDER BY bm25(pages_fts)
         LIMIT ?3",
    )?;

    let rows = stmt.query_map(params![fts_query, uname, limit], |row| {
        Ok(SearchHit {
            rel_path: row.get(0)?,
            node_id: row.get(1)?,
            title: row.get(2)?,
            snippet: row.get(3)?,
            rank: row.get(4)?,
        })
    })?;

    let mut hits = Vec::new();
    for hit in rows {
        hits.push(hit?);
    }
    Ok(hits)
}

fn search_with_offset_conn(
    conn: &Connection,
    query: &str,
    limit: usize,
    offset: usize,
) -> Result<Vec<SearchHit>> {
    let Some(fts_query) = build_fts_query(query) else {
        return Ok(Vec::new());
    };
    let limit = i64::try_from(limit.clamp(1, 5000)).unwrap_or(50);
    let offset = i64::try_from(offset).unwrap_or(i64::MAX);

    let mut stmt = conn.prepare(
        "SELECT
             pages_fts.rel_path,
             COALESCE(pages.node_id, pages_fts.rel_path),
             pages_fts.title,
             snippet(pages_fts, 2, '[', ']', '…', 16),
             bm25(pages_fts)
         FROM pages_fts
         LEFT JOIN pages ON pages.rel_path = pages_fts.rel_path
         WHERE pages_fts MATCH ?1
         ORDER BY bm25(pages_fts)
         LIMIT ?2 OFFSET ?3",
    )?;

    let rows = stmt.query_map(params![fts_query, limit, offset], |row| {
        Ok(SearchHit {
            rel_path: row.get(0)?,
            node_id: row.get(1)?,
            title: row.get(2)?,
            snippet: row.get(3)?,
            rank: row.get(4)?,
        })
    })?;

    let mut hits = Vec::new();
    for hit in rows {
        hits.push(hit?);
    }
    Ok(hits)
}

fn collect_page_entries(
    nodes: &[TreeNode],
    inherited: &HashSet<String>,
    out: &mut Vec<(String, HashSet<String>)>,
) {
    for node in nodes {
        let mut readers = inherited.clone();
        if let Some(owner) = node.owner.as_deref() {
            let clean = owner.trim().to_ascii_lowercase();
            if !clean.is_empty() {
                readers.insert(clean);
            }
        }
        for entry in &node.shared_with {
            let clean = entry.username.trim().to_ascii_lowercase();
            if !clean.is_empty() {
                readers.insert(clean);
            }
        }
        if node.kind == NodeKind::Page {
            out.push((node.rel_path.clone(), readers.clone()));
        }
        collect_page_entries(&node.children, &readers, out);
    }
}

fn compute_vault_fingerprint(vault: &Vault) -> Result<String> {
    const MAX_DEPTH: usize = 64;
    fn walk(
        dir: &Path,
        rel_prefix: &str,
        depth: usize,
        entries: &mut Vec<(String, u64, u128)>,
    ) -> Result<()> {
        if depth > MAX_DEPTH {
            return Ok(());
        }
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let ft = entry.file_type()?;
            if ft.is_symlink() {
                continue;
            }
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if name_str.starts_with('.') || name_str == "assets" {
                continue;
            }
            if ft.is_dir() {
                let sub = entry.path();
                let rel = if rel_prefix.is_empty() {
                    name_str.into_owned()
                } else {
                    format!("{rel_prefix}/{name_str}")
                };
                for marker in ["index.md", "_node.toml"] {
                    let p = sub.join(marker);
                    if let Ok(meta) = fs::metadata(&p) {
                        let mtime = meta
                            .modified()
                            .ok()
                            .and_then(|m| m.duration_since(UNIX_EPOCH).ok())
                            .map_or(0, |d| d.as_nanos());
                        entries.push((format!("{rel}/{marker}"), meta.len(), mtime));
                    }
                }
                walk(&sub, &rel, depth + 1, entries)?;
            }
        }
        Ok(())
    }
    let mut entries = Vec::new();
    walk(vault.root(), "", 0, &mut entries)?;
    entries.sort_by(|a, b| a.0.cmp(&b.0));

    let mut hasher = Sha256::new();
    for (rel, size, mtime) in &entries {
        hasher.update(rel.as_bytes());
        hasher.update(b":");
        hasher.update(size.to_le_bytes());
        hasher.update(mtime.to_le_bytes());
        hasher.update(b"\n");
    }
    Ok(crate::fs_atomic::encode_hex(&hasher.finalize()))
}

fn extract_searchable_body(doc: &PageDoc) -> String {
    let mut parts: Vec<String> = Vec::new();

    for (id, content) in &doc.markdown_blocks {
        let is_text = doc
            .canvas
            .blocks
            .get(id)
            .is_none_or(|b| matches!(b.kind, BlockKind::Text { .. }));
        if !is_text {
            continue;
        }
        let trimmed = content.trim();
        if !trimmed.is_empty() {
            parts.push(trimmed.to_string());
        }
    }

    for block in doc.canvas.blocks.values() {
        match &block.kind {
            BlockKind::Image { alt, caption, .. } => {
                if let Some(a) = alt {
                    parts.push(a.clone());
                }
                if let Some(c) = caption {
                    parts.push(c.clone());
                }
            }
            BlockKind::Bookmark {
                url,
                title,
                description,
                site_name,
                ..
            } => {
                parts.push(url.clone());
                if let Some(t) = title {
                    parts.push(t.clone());
                }
                if let Some(d) = description {
                    parts.push(d.clone());
                }
                if let Some(s) = site_name {
                    parts.push(s.clone());
                }
            }
            BlockKind::Video { title, url, .. } => {
                if let Some(t) = title {
                    parts.push(t.clone());
                }
                if let Some(u) = url {
                    parts.push(u.clone());
                }
            }
            BlockKind::Pdf { title, .. } => {
                if let Some(t) = title {
                    parts.push(t.clone());
                }
            }
            BlockKind::Text { .. } => {}
        }
    }

    parts.join("\n")
}

fn insert_page_in_tx(tx: &rusqlite::Transaction<'_>, rel_path: &str, doc: &PageDoc) -> Result<()> {
    let node_id = doc
        .meta
        .as_ref()
        .map(|m| m.id.as_str())
        .unwrap_or(rel_path);
    let title = doc
        .title
        .as_deref()
        .or_else(|| doc.meta.as_ref().and_then(|m| m.title.as_deref()))
        .unwrap_or("");
    let updated_at = doc
        .meta
        .as_ref()
        .and_then(|m| m.updated_at.map(|dt| dt.to_rfc3339()));
    let tags = doc
        .meta
        .as_ref()
        .map(|m| m.tags.join(" "))
        .unwrap_or_default();
    let body = extract_searchable_body(doc);

    tx.execute(
        "INSERT INTO pages (rel_path, node_id, title, updated_at) VALUES (?1, ?2, ?3, ?4)",
        params![rel_path, node_id, title, updated_at],
    )?;
    tx.execute(
        "INSERT INTO pages_fts (rel_path, title, body, tags) VALUES (?1, ?2, ?3, ?4)",
        params![rel_path, title, body, tags],
    )?;
    Ok(())
}

fn build_fts_query(raw: &str) -> Option<String> {
    let bounded: String = raw.chars().take(256).collect();
    let tokens: Vec<String> = bounded
        .split(|c: char| !c.is_alphanumeric())
        .filter(|tok| !tok.is_empty())
        .take(16)
        .map(|tok| format!("\"{tok}\"*"))
        .collect();

    if tokens.is_empty() {
        None
    } else {
        Some(tokens.join(" "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{new_block_id, BlockKind, CanvasBlock};
    use tempfile::tempdir;

    #[test]
    fn rebuild_search_upsert_and_remove() {
        let tmp = tempdir().unwrap();
        let vault = Vault::open_or_init(tmp.path()).unwrap();
        let nb = vault.create_container(None, "Notes").unwrap();
        let mut p1 = vault
            .create_page(&nb.rel_path, "Étude sur l'architecture")
            .unwrap();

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
        p1.doc.markdown_blocks.insert(
            bid.clone(),
            "Stockage local-first avec SQLite FTS5.".to_string(),
        );
        vault.save_page(&p1.rel_path, &mut p1.doc).unwrap();

        let mut index = SearchIndex::open(&vault.index_db_path()).unwrap();
        let count = index.rebuild(&vault).unwrap();
        assert_eq!(count, 1);

        // Insensible aux accents français
        let hits = index.search("etude", 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].rel_path, p1.rel_path);

        // Tolérant à la ponctuation
        let hits_punct = index.search("local-first:sqlite", 10).unwrap();
        assert_eq!(hits_punct.len(), 1);

        // Mise à jour ciblée
        p1.doc
            .markdown_blocks
            .insert(bid, "Synchronisation Tauri Android.".to_string());
        vault.save_page(&p1.rel_path, &mut p1.doc).unwrap();
        index.upsert_page(&p1.rel_path, &p1.doc).unwrap();

        assert!(index.search("sqlite", 10).unwrap().is_empty());
        assert_eq!(index.search("android", 10).unwrap().len(), 1);

        // Suppression
        index.remove_page(&p1.rel_path).unwrap();
        assert!(index.search("android", 10).unwrap().is_empty());
    }

    #[test]
    fn sync_if_needed_skips_unchanged_vault_and_search_for_user_enforces_acl() {
        let tmp = tempdir().unwrap();
        let vault = Vault::open_or_init(tmp.path()).unwrap();
        let nb = vault.create_container(None, "Travail").unwrap();
        vault.set_node_owner(&nb.rel_path, "boss").unwrap();

        let mut p_priv = vault.create_page(&nb.rel_path, "Secret").unwrap();
        let b1 = new_block_id();
        p_priv.doc.canvas.blocks.insert(
            b1.clone(),
            CanvasBlock {
                x: 0.0,
                y: 0.0,
                w: 300.0,
                h: None,
                z: 1,
                kind: BlockKind::Text { bg: None },
            },
        );
        p_priv
            .doc
            .markdown_blocks
            .insert(b1, "MotCleCommun secret".to_string());
        vault.save_page(&p_priv.rel_path, &mut p_priv.doc).unwrap();

        let mut p_shared = vault.create_page(&nb.rel_path, "Partage").unwrap();
        let b2 = new_block_id();
        p_shared.doc.canvas.blocks.insert(
            b2.clone(),
            CanvasBlock {
                x: 0.0,
                y: 0.0,
                w: 300.0,
                h: None,
                z: 1,
                kind: BlockKind::Text { bg: None },
            },
        );
        p_shared
            .doc
            .markdown_blocks
            .insert(b2, "MotCleCommun partage".to_string());
        vault
            .save_page(&p_shared.rel_path, &mut p_shared.doc)
            .unwrap();
        vault
            .set_node_sharing(
                &p_shared.rel_path,
                vec![crate::model::ShareEntry {
                    username: "alice".to_string(),
                    access: crate::model::ShareAccess::Read,
                }],
            )
            .unwrap();

        let mut index = SearchIndex::open(&vault.index_db_path()).unwrap();
        assert!(index.sync_if_needed(&vault).unwrap());
        assert!(!index.sync_if_needed(&vault).unwrap());

        let alice_hits = index.search_for_user("MotCleCommun", "alice", 10).unwrap();
        assert_eq!(alice_hits.len(), 1);
        assert_eq!(alice_hits[0].rel_path, p_shared.rel_path);

        let boss_hits = index.search_for_user("MotCleCommun", "boss", 10).unwrap();
        assert_eq!(boss_hits.len(), 2);

        // B-83 : refresh_acl ne doit pas masquer une modification externe sur disque
        let mut p_ext = vault.create_page(&nb.rel_path, "Externe").unwrap();
        let b3 = new_block_id();
        p_ext.doc.canvas.blocks.insert(
            b3.clone(),
            CanvasBlock {
                x: 0.0,
                y: 0.0,
                w: 300.0,
                h: None,
                z: 1,
                kind: BlockKind::Text { bg: None },
            },
        );
        p_ext
            .doc
            .markdown_blocks
            .insert(b3, "MotExterneRebuild".to_string());
        vault.save_page(&p_ext.rel_path, &mut p_ext.doc).unwrap();
        index.refresh_acl(&vault).unwrap();
        assert!(index.sync_if_needed(&vault).unwrap());
        assert_eq!(index.search("MotExterneRebuild", 10).unwrap().len(), 1);
    }
}
