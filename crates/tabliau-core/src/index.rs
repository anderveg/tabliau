use std::fs;
use std::path::Path;

use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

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

/// Index SQLite FTS5 reconstructible à la volée depuis les fichiers sur disque.
pub struct SearchIndex {
    conn: Connection,
}

impl SearchIndex {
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
        let mut page_paths = Vec::new();
        collect_page_paths(&tree, &mut page_paths);

        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM pages", [])?;
        tx.execute("DELETE FROM pages_fts", [])?;

        let mut indexed = 0usize;
        for rel_path in page_paths {
            match vault.load_page(&rel_path) {
                Ok(doc) => {
                    insert_page_in_tx(&tx, &rel_path, &doc)?;
                    indexed += 1;
                }
                Err(e) => {
                    eprintln!("tabliau: page ignorée lors de l'indexation ({rel_path}): {e}");
                }
            }
        }

        tx.commit()?;
        Ok(indexed)
    }

    /// Met à jour ou insère une page unique dans l'index.
    pub fn upsert_page(&mut self, rel_path: &str, doc: &PageDoc) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM pages WHERE rel_path = ?1", params![rel_path])?;
        tx.execute(
            "DELETE FROM pages_fts WHERE rel_path = ?1",
            params![rel_path],
        )?;
        insert_page_in_tx(&tx, rel_path, doc)?;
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
        tx.commit()?;
        Ok(())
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
        let Some(fts_query) = build_fts_query(query) else {
            return Ok(Vec::new());
        };
        let limit = i64::try_from(limit.clamp(1, 5000)).unwrap_or(50);
        let offset = i64::try_from(offset).unwrap_or(i64::MAX);

        let mut stmt = self.conn.prepare(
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
}

fn collect_page_paths(nodes: &[TreeNode], out: &mut Vec<String>) {
    for node in nodes {
        if node.kind == NodeKind::Page {
            out.push(node.rel_path.clone());
        }
        collect_page_paths(&node.children, out);
    }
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
}
