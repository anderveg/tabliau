use std::collections::{BTreeMap, HashSet};

use crate::model::{
    new_block_id, BlockKind, CanvasBlock, CanvasDoc, NodeMeta, PageDoc, VideoSource,
    SCHEMA_VERSION,
};

/// Bloc extrait d'un fichier `index.md`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedBlock {
    pub id: String,
    pub kind_hint: Option<String>,
    pub source_hint: Option<String>,
    pub content: String,
}

/// Résultat du parsing d'un fichier `index.md`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedMarkdown {
    pub title: Option<String>,
    pub blocks: Vec<ParsedBlock>,
    pub unanchored_body: Option<String>,
}

/// Parse une ligne d'ancre `<!-- tabliau:block id="..." [type="..."] [source="..."] -->`.
fn parse_block_anchor(line: &str) -> Option<(String, Option<String>, Option<String>)> {
    let trimmed = line.trim();
    let inner = trimmed.strip_prefix("<!--")?.strip_suffix("-->")?.trim();
    let rest = inner.strip_prefix("tabliau:block")?.trim();

    let id = extract_attr(rest, "id")?;
    if id.is_empty() {
        return None;
    }
    let kind_hint = extract_attr(rest, "type");
    let source_hint = extract_attr(rest, "source");
    Some((id, kind_hint, source_hint))
}

fn extract_attr(input: &str, name: &str) -> Option<String> {
    let needle = format!("{name}=\"");
    let idx = input.find(&needle)?;
    // Vérifie que l'attribut est soit au début, soit précédé d'un espace.
    if idx > 0 && !input.as_bytes()[idx - 1].is_ascii_whitespace() {
        return None;
    }
    let after = &input[idx + needle.len()..];
    let end = after.find('"')?;
    Some(after[..end].to_string())
}

fn detect_fence(line: &str) -> Option<(char, usize)> {
    let trimmed = line.trim_start();
    let first = trimmed.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let count = trimmed.chars().take_while(|&c| c == first).count();
    if count >= 3 {
        Some((first, count))
    } else {
        None
    }
}

/// Parse un fichier `index.md` en titre, blocs ancrés et éventuel contenu non ancré.
pub fn parse_index_md(raw: &str) -> ParsedMarkdown {
    let normalized = raw.replace("\r\n", "\n");
    let mut preamble_lines: Vec<&str> = Vec::new();
    let mut blocks: Vec<ParsedBlock> = Vec::new();

    let mut current_id: Option<String> = None;
    let mut current_hint: Option<String> = None;
    let mut current_source: Option<String> = None;
    let mut current_lines: Vec<&str> = Vec::new();
    let mut active_fence: Option<(char, usize)> = None;

    for line in normalized.lines() {
        if let Some((fence_ch, fence_len)) = active_fence {
            if let Some((ch, len)) = detect_fence(line) {
                if ch == fence_ch && len >= fence_len {
                    let after = line.trim_start()[len..].trim();
                    if after.is_empty() {
                        active_fence = None;
                    }
                }
            }
            if current_id.is_some() {
                current_lines.push(line);
            } else {
                preamble_lines.push(line);
            }
            continue;
        }

        if let Some((id, kind_hint, source_hint)) = parse_block_anchor(line) {
            if let Some(prev_id) = current_id.take() {
                blocks.push(ParsedBlock {
                    id: prev_id,
                    kind_hint: current_hint.take(),
                    source_hint: current_source.take(),
                    content: current_lines.join("\n").trim().to_string(),
                });
                current_lines.clear();
            }
            current_id = Some(id);
            current_hint = kind_hint;
            current_source = source_hint;
            continue;
        }

        if let Some((ch, len)) = detect_fence(line) {
            active_fence = Some((ch, len));
        }

        if current_id.is_some() {
            current_lines.push(line);
        } else {
            preamble_lines.push(line);
        }
    }

    if let Some(last_id) = current_id {
        blocks.push(ParsedBlock {
            id: last_id,
            kind_hint: current_hint,
            source_hint: current_source,
            content: current_lines.join("\n").trim().to_string(),
        });
    }

    // Extraire le `# Titre` éventuel en tête du préambule (hors ligne vide initiale).
    let mut title: Option<String> = None;
    let mut body_start = 0;
    for (idx, line) in preamble_lines.iter().enumerate() {
        let t = line.trim();
        if t.is_empty() {
            body_start = idx + 1;
            continue;
        }
        if let Some(rest) = t.strip_prefix("# ") {
            let candidate = rest.trim();
            if !candidate.is_empty() {
                title = Some(candidate.to_string());
                body_start = idx + 1;
            }
        }
        break;
    }

    let unanchored = preamble_lines[body_start..].join("\n").trim().to_string();
    let unanchored_body = if unanchored.is_empty() {
        None
    } else {
        Some(unanchored)
    };

    ParsedMarkdown {
        title,
        blocks,
        unanchored_body,
    }
}

fn next_auto_position(blocks: &BTreeMap<String, CanvasBlock>) -> (f64, f64, i32) {
    if blocks.is_empty() {
        return (80.0, 100.0, 1);
    }

    let mut max_bottom = 100.0_f64;
    let mut max_z = 0_i32;
    for block in blocks.values() {
        let bottom = block.y + block.h.unwrap_or(160.0);
        if bottom > max_bottom {
            max_bottom = bottom;
        }
        if block.z > max_z {
            max_z = block.z;
        }
    }

    (80.0, max_bottom + 40.0, max_z + 1)
}

fn escape_md_label(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\r' | '\n' => out.push(' '),
            '\\' => out.push_str("\\\\"),
            '[' => out.push_str("\\["),
            ']' => out.push_str("\\]"),
            _ => out.push(ch),
        }
    }
    out.trim().to_string()
}

fn unescape_md_label(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if let Some(next) = chars.next() {
                out.push(next);
            } else {
                out.push('\\');
            }
        } else {
            out.push(ch);
        }
    }
    out.trim().to_string()
}

fn escape_md_target(raw: &str) -> String {
    let clean = raw
        .replace(['\r', '\n'], "")
        .replace('<', "%3C")
        .replace('>', "%3E");
    let trimmed = clean.trim();
    if trimmed.contains([' ', '(', ')']) {
        format!("<{trimmed}>")
    } else {
        trimmed.to_string()
    }
}

fn extract_md_target(content: &str, is_image: bool) -> Option<(Option<String>, String)> {
    let trimmed = content.trim();
    let after = if is_image {
        trimmed.strip_prefix("![")?
    } else {
        trimmed.strip_prefix('[')?
    };

    let bytes = after.as_bytes();
    let mut i = 0;
    let mut escaped = false;
    let mut close_label = None;
    while i < bytes.len() {
        let b = bytes[i];
        if escaped {
            escaped = false;
            i += 1;
            continue;
        }
        if b == b'\\' {
            escaped = true;
            i += 1;
            continue;
        }
        if b == b']' && i + 1 < bytes.len() && bytes[i + 1] == b'(' {
            close_label = Some(i);
            break;
        }
        i += 1;
    }

    let close_idx = close_label?;
    let label = unescape_md_label(&after[..close_idx]);
    let after_paren = &after[close_idx + 2..];

    let target = if let Some(rest) = after_paren.strip_prefix('<') {
        let end = rest.find(">)")?;
        rest[..end].trim().to_string()
    } else {
        let mut depth = 1usize;
        let mut end = None;
        for (idx, ch) in after_paren.char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(idx);
                        break;
                    }
                }
                _ => {}
            }
        }
        let raw_inner = after_paren[..end?].trim();
        if let Some(ws) = raw_inner.find(|c: char| c.is_whitespace()) {
            let candidate_url = raw_inner[..ws].trim();
            let rest = raw_inner[ws..].trim();
            if rest.starts_with('"') || rest.starts_with('\'') || rest.starts_with('(') {
                candidate_url.to_string()
            } else {
                raw_inner.to_string()
            }
        } else {
            raw_inner.to_string()
        }
    };

    if target.is_empty() {
        None
    } else {
        Some((if label.is_empty() { None } else { Some(label) }, target))
    }
}

fn kind_from_hint(hint: Option<&str>, source_hint: Option<&str>, content: &str) -> BlockKind {
    match hint {
        Some("image") => extract_md_target(content, true)
            .map(|(alt, asset)| BlockKind::Image {
                asset,
                alt,
                caption: None,
            })
            .unwrap_or(BlockKind::Text { bg: None }),
        Some("bookmark") => extract_md_target(content, false)
            .map(|(title, url)| BlockKind::Bookmark {
                url,
                title,
                description: None,
                site_name: None,
                favicon: None,
                thumbnail: None,
                fetched_at: None,
            })
            .unwrap_or(BlockKind::Text { bg: None }),
        Some("video") => extract_md_target(content, false)
            .map(|(title, target)| {
                if source_hint == Some("local") {
                    BlockKind::Video {
                        source: VideoSource::Local,
                        provider: Some("local".to_string()),
                        video_id: None,
                        url: None,
                        embed_url: None,
                        title,
                        thumbnail: None,
                        asset: Some(target),
                    }
                } else {
                    BlockKind::Video {
                        source: VideoSource::Remote,
                        provider: None,
                        video_id: None,
                        url: Some(target),
                        embed_url: None,
                        title,
                        thumbnail: None,
                        asset: None,
                    }
                }
            })
            .unwrap_or(BlockKind::Text { bg: None }),
        Some("pdf") => extract_md_target(content, false)
            .map(|(title, asset)| BlockKind::Pdf {
                asset,
                title,
                thumbnail: None,
                page_count: None,
            })
            .unwrap_or(BlockKind::Text { bg: None }),
        _ => BlockKind::Text { bg: None },
    }
}

fn insert_auto_text_block(canvas: &mut CanvasDoc) -> String {
    let id = new_block_id();
    let (x, y, z) = next_auto_position(&canvas.blocks);
    canvas.blocks.insert(
        id.clone(),
        CanvasBlock {
            x,
            y,
            w: 560.0,
            h: None,
            z,
            kind: BlockKind::Text { bg: None },
        },
    );
    id
}

/// Réconcilie un `index.md` parsé avec un `canvas.json` et un `_node.toml` éventuels.
pub fn reconcile_page(
    parsed: ParsedMarkdown,
    canvas: Option<CanvasDoc>,
    meta: Option<NodeMeta>,
) -> PageDoc {
    let mut canvas = canvas.unwrap_or_default();
    canvas.schema_version = SCHEMA_VERSION;

    let mut markdown_blocks = BTreeMap::new();
    let mut kept_ids = HashSet::new();

    if parsed.blocks.is_empty() {
        if let Some(body) = parsed.unanchored_body {
            // Fichier Markdown brut sans ancre : réutiliser le 1er bloc texte existant si possible.
            let existing_text_id = canvas
                .blocks
                .iter()
                .find(|(_, b)| matches!(b.kind, BlockKind::Text { .. }))
                .map(|(id, _)| id.clone());

            let block_id = existing_text_id
                .unwrap_or_else(|| insert_auto_text_block(&mut canvas));
            kept_ids.insert(block_id.clone());
            markdown_blocks.insert(block_id, body);
        } else if !canvas.blocks.is_empty() {
            // index.md vidé/tronqué accidentellement : préserver le canvas et ses arêtes.
            for id in canvas.blocks.keys() {
                kept_ids.insert(id.clone());
                markdown_blocks.entry(id.clone()).or_default();
            }
        }
    } else {
        if let Some(body) = parsed.unanchored_body {
            let id = insert_auto_text_block(&mut canvas);
            kept_ids.insert(id.clone());
            markdown_blocks.insert(id, body);
        }

        for block in parsed.blocks {
            let block_id = if kept_ids.contains(&block.id) {
                let mut next_id = new_block_id();
                while kept_ids.contains(&next_id) {
                    next_id = new_block_id();
                }
                next_id
            } else {
                block.id
            };
            kept_ids.insert(block_id.clone());
            if !canvas.blocks.contains_key(&block_id) {
                let (x, y, z) = next_auto_position(&canvas.blocks);
                let kind = kind_from_hint(
                    block.kind_hint.as_deref(),
                    block.source_hint.as_deref(),
                    &block.content,
                );
                canvas.blocks.insert(
                    block_id.clone(),
                    CanvasBlock {
                        x,
                        y,
                        w: 560.0,
                        h: None,
                        z,
                        kind,
                    },
                );
            }
            markdown_blocks.insert(block_id, block.content);
        }
    }

    // Tout bloc absent de `index.md` est retiré de `canvas.json` (les fichiers `assets/` restent intacts).
    canvas.blocks.retain(|id, _| kept_ids.contains(id));
    canvas.edges.retain(|e| {
        e.from != e.to
            && canvas.blocks.contains_key(&e.from)
            && canvas.blocks.contains_key(&e.to)
    });

    let title = parsed
        .title
        .or_else(|| meta.as_ref().and_then(|m| m.title.clone()));

    PageDoc {
        meta,
        title,
        canvas,
        markdown_blocks,
    }
}

/// Normalise un titre sur une seule ligne (supprime retours à la ligne et caractères de contrôle, max 300 chars).
pub fn sanitize_title(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(300));
    let mut last_space = true;
    for ch in raw.chars() {
        if ch == '\r' || ch == '\n' || ch.is_control() {
            if !last_space {
                out.push(' ');
                last_space = true;
            }
            continue;
        }
        if ch.is_whitespace() {
            if !last_space {
                out.push(' ');
                last_space = true;
            }
            continue;
        }
        out.push(ch);
        last_space = false;
        if out.chars().count() >= 300 {
            break;
        }
    }
    out.trim().to_string()
}

/// Sérialise un `PageDoc` en Markdown GFM lisible brut avec ancres `<!-- tabliau:block ... -->`.
pub fn serialize_index_md(doc: &PageDoc) -> String {
    let mut out = String::new();

    let title = doc
        .title
        .as_deref()
        .or_else(|| doc.meta.as_ref().and_then(|m| m.title.as_deref()));

    if let Some(t) = title {
        let clean = sanitize_title(t);
        if !clean.is_empty() {
            out.push_str("# ");
            out.push_str(&clean);
            out.push_str("\n\n");
        }
    }

    let mut ordered: Vec<(&String, &CanvasBlock)> = doc.canvas.blocks.iter().collect();
    ordered.sort_by(|(id_a, a), (id_b, b)| {
        (a.y.round() as i64, a.x.round() as i64, id_a.as_str()).cmp(&(
            b.y.round() as i64,
            b.x.round() as i64,
            id_b.as_str(),
        ))
    });

    for (idx, (id, block)) in ordered.iter().enumerate() {
        if idx > 0 {
            out.push('\n');
        }

        match &block.kind {
            BlockKind::Text { .. } => {
                out.push_str(&format!("<!-- tabliau:block id=\"{id}\" -->\n"));
                if let Some(content) = doc.markdown_blocks.get(*id) {
                    let trimmed = content.trim();
                    if !trimmed.is_empty() {
                        out.push_str(trimmed);
                        out.push('\n');
                    }
                }
            }
            BlockKind::Image { asset, alt, .. } => {
                out.push_str(&format!("<!-- tabliau:block id=\"{id}\" type=\"image\" -->\n"));
                let alt_text = escape_md_label(alt.as_deref().unwrap_or(""));
                let target = escape_md_target(asset);
                out.push_str(&format!("![{alt_text}]({target})\n"));
            }
            BlockKind::Bookmark { url, title, .. } => {
                out.push_str(&format!(
                    "<!-- tabliau:block id=\"{id}\" type=\"bookmark\" -->\n"
                ));
                let label = escape_md_label(title.as_deref().unwrap_or(url.as_str()));
                let target = escape_md_target(url);
                out.push_str(&format!("[{label}]({target})\n"));
            }
            BlockKind::Video {
                source,
                url,
                asset,
                title,
                ..
            } => {
                if *source == VideoSource::Local {
                    out.push_str(&format!(
                        "<!-- tabliau:block id=\"{id}\" type=\"video\" source=\"local\" -->\n"
                    ));
                } else {
                    out.push_str(&format!("<!-- tabliau:block id=\"{id}\" type=\"video\" -->\n"));
                }
                let target_raw = if *source == VideoSource::Local {
                    asset.as_deref().or(url.as_deref()).unwrap_or("assets/video.mp4")
                } else {
                    url.as_deref().or(asset.as_deref()).unwrap_or("assets/video.mp4")
                };
                let label = escape_md_label(title.as_deref().unwrap_or(target_raw));
                let target = escape_md_target(target_raw);
                out.push_str(&format!("[{label}]({target})\n"));
            }
            BlockKind::Pdf { asset, title, .. } => {
                out.push_str(&format!("<!-- tabliau:block id=\"{id}\" type=\"pdf\" -->\n"));
                let label = escape_md_label(title.as_deref().unwrap_or(asset.as_str()));
                let target = escape_md_target(asset);
                out.push_str(&format!("[{label}]({target})\n"));
            }
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_with_all_four_block_types() {
        let mut blocks = BTreeMap::new();
        blocks.insert(
            "b_01JGQ3A".to_string(),
            CanvasBlock {
                x: 80.0,
                y: 100.0,
                w: 460.0,
                h: None,
                z: 1,
                kind: BlockKind::Text { bg: None },
            },
        );
        blocks.insert(
            "b_01JGQ3B".to_string(),
            CanvasBlock {
                x: 580.0,
                y: 100.0,
                w: 420.0,
                h: Some(280.0),
                z: 2,
                kind: BlockKind::Image {
                    asset: "assets/a3f9c12e8b04.webp".to_string(),
                    alt: Some("Schéma".to_string()),
                    caption: None,
                },
            },
        );
        blocks.insert(
            "b_01JGQ3C".to_string(),
            CanvasBlock {
                x: 80.0,
                y: 360.0,
                w: 380.0,
                h: None,
                z: 3,
                kind: BlockKind::Bookmark {
                    url: "https://github.com/AlienTechSoftware/notecraft".to_string(),
                    title: Some("NoteCraft".to_string()),
                    description: None,
                    site_name: None,
                    favicon: None,
                    thumbnail: None,
                    fetched_at: None,
                },
            },
        );
        blocks.insert(
            "b_01JGQ3D".to_string(),
            CanvasBlock {
                x: 500.0,
                y: 420.0,
                w: 480.0,
                h: Some(270.0),
                z: 4,
                kind: BlockKind::Video {
                    source: VideoSource::Remote,
                    provider: Some("youtube".to_string()),
                    video_id: Some("example".to_string()),
                    url: Some("https://www.youtube.com/watch?v=example".to_string()),
                    embed_url: Some("https://www.youtube-nocookie.com/embed/example".to_string()),
                    title: Some("Conférence".to_string()),
                    thumbnail: None,
                    asset: None,
                },
            },
        );

        let mut md_blocks = BTreeMap::new();
        md_blocks.insert(
            "b_01JGQ3A".to_string(),
            "## Idées\n\nDu **Markdown** propre.".to_string(),
        );

        let doc = PageDoc {
            meta: None,
            title: Some("Architecture Tabliau".to_string()),
            canvas: CanvasDoc {
                schema_version: SCHEMA_VERSION,
                viewport: Default::default(),
                blocks,
                edges: Vec::new(),
            },
            markdown_blocks: md_blocks,
        };

        let serialized = serialize_index_md(&doc);
        let parsed = parse_index_md(&serialized);
        let reconciled = reconcile_page(parsed, Some(doc.canvas.clone()), None);

        assert_eq!(reconciled.title.as_deref(), Some("Architecture Tabliau"));
        assert_eq!(reconciled.canvas.blocks, doc.canvas.blocks);
        assert_eq!(
            reconciled.markdown_blocks.get("b_01JGQ3A").unwrap(),
            "## Idées\n\nDu **Markdown** propre."
        );
    }

    #[test]
    fn ignores_anchors_inside_fenced_code_blocks() {
        let raw = "\
# Note technique

<!-- tabliau:block id=\"b_real\" -->
Exemple :

```markdown
<!-- tabliau:block id=\"b_fake\" -->
Ceci est un exemple de syntaxe.
```
";
        let parsed = parse_index_md(raw);
        assert_eq!(parsed.blocks.len(), 1);
        assert_eq!(parsed.blocks[0].id, "b_real");
        assert!(parsed.blocks[0].content.contains("b_fake"));
    }

    #[test]
    fn reconciles_raw_unanchored_markdown_and_manual_edits() {
        let raw = "# Importée\n\nParagraphe sans ancre.\n";
        let parsed = parse_index_md(raw);
        let doc = reconcile_page(parsed, None, None);

        assert_eq!(doc.title.as_deref(), Some("Importée"));
        assert_eq!(doc.canvas.blocks.len(), 1);
        let first_id = doc.canvas.blocks.keys().next().unwrap().clone();
        assert_eq!(
            doc.markdown_blocks.get(&first_id).unwrap(),
            "Paragraphe sans ancre."
        );

        // Ajout manuel d'un bloc + suppression du premier bloc
        let edited_md = "# Importée\n\n<!-- tabliau:block id=\"b_manual\" -->\nNouveau bloc\n";
        let parsed_edited = parse_index_md(edited_md);
        let doc2 = reconcile_page(parsed_edited, Some(doc.canvas), None);

        assert_eq!(doc2.canvas.blocks.len(), 1);
        assert!(doc2.canvas.blocks.contains_key("b_manual"));
        assert!(!doc2.canvas.blocks.contains_key(&first_id));
    }

    #[test]
    fn roundtrip_escapes_brackets_parens_and_preserves_local_video_without_canvas() {
        let mut blocks = BTreeMap::new();
        blocks.insert(
            "b_img".to_string(),
            CanvasBlock {
                x: 10.0,
                y: 10.0,
                w: 300.0,
                h: None,
                z: 1,
                kind: BlockKind::Image {
                    asset: "assets/img (1).png".to_string(),
                    alt: Some("Note [v2]".to_string()),
                    caption: None,
                },
            },
        );
        blocks.insert(
            "b_bm".to_string(),
            CanvasBlock {
                x: 10.0,
                y: 200.0,
                w: 300.0,
                h: None,
                z: 2,
                kind: BlockKind::Bookmark {
                    url: "https://fr.wikipedia.org/wiki/Rust_(langage)".to_string(),
                    title: Some("Rust [doc] (officielle)".to_string()),
                    description: None,
                    site_name: None,
                    favicon: None,
                    thumbnail: None,
                    fetched_at: None,
                },
            },
        );
        blocks.insert(
            "b_vid".to_string(),
            CanvasBlock {
                x: 10.0,
                y: 400.0,
                w: 480.0,
                h: Some(270.0),
                z: 3,
                kind: BlockKind::Video {
                    source: VideoSource::Local,
                    provider: Some("local".to_string()),
                    video_id: None,
                    url: None,
                    embed_url: None,
                    title: Some("Démo [locale]".to_string()),
                    thumbnail: None,
                    asset: Some("assets/demo.mp4".to_string()),
                },
            },
        );

        let doc = PageDoc {
            meta: None,
            title: Some("Échappement".to_string()),
            canvas: CanvasDoc {
                schema_version: SCHEMA_VERSION,
                viewport: Default::default(),
                blocks,
                edges: Vec::new(),
            },
            markdown_blocks: BTreeMap::new(),
        };

        let md = serialize_index_md(&doc);
        let parsed = parse_index_md(&md);
        // Reconcile sans canvas.json pour vérifier la reconstruction fidèle depuis index.md seul
        let rebuilt = reconcile_page(parsed, None, None);

        assert_eq!(
            rebuilt.canvas.blocks["b_img"].kind,
            BlockKind::Image {
                asset: "assets/img (1).png".to_string(),
                alt: Some("Note [v2]".to_string()),
                caption: None,
            }
        );
        assert_eq!(
            rebuilt.canvas.blocks["b_bm"].kind,
            BlockKind::Bookmark {
                url: "https://fr.wikipedia.org/wiki/Rust_(langage)".to_string(),
                title: Some("Rust [doc] (officielle)".to_string()),
                description: None,
                site_name: None,
                favicon: None,
                thumbnail: None,
                fetched_at: None,
            }
        );
        assert_eq!(
            rebuilt.canvas.blocks["b_vid"].kind,
            BlockKind::Video {
                source: VideoSource::Local,
                provider: Some("local".to_string()),
                video_id: None,
                url: None,
                embed_url: None,
                title: Some("Démo [locale]".to_string()),
                thumbnail: None,
                asset: Some("assets/demo.mp4".to_string()),
            }
        );
    }

    #[test]
    fn reconcile_prunes_orphan_edges_when_block_removed() {
        use crate::model::{CanvasEdge, EdgeStyle};
        let mut canvas = CanvasDoc::default();
        canvas.blocks.insert(
            "b_1".to_string(),
            CanvasBlock {
                x: 0.0,
                y: 0.0,
                w: 300.0,
                h: None,
                z: 1,
                kind: BlockKind::Text { bg: None },
            },
        );
        canvas.blocks.insert(
            "b_2".to_string(),
            CanvasBlock {
                x: 400.0,
                y: 0.0,
                w: 300.0,
                h: None,
                z: 2,
                kind: BlockKind::Text { bg: None },
            },
        );
        canvas.edges.push(CanvasEdge {
            id: "e_1".to_string(),
            from: "b_1".to_string(),
            to: "b_2".to_string(),
            label: None,
            color: None,
            style: EdgeStyle::Solid,
        });

        let md = "# Test\n\n<!-- tabliau:block id=\"b_1\" -->\nSeul b_1 reste\n";
        let reconciled = reconcile_page(parse_index_md(md), Some(canvas), None);
        assert!(reconciled.canvas.edges.is_empty());
    }

    #[test]
    fn multiline_title_does_not_inject_orphan_block() {
        let doc = PageDoc {
            meta: None,
            title: Some("Titre\n# Sous-titre injecté\n\nParagraphe".to_string()),
            canvas: CanvasDoc::default(),
            markdown_blocks: BTreeMap::new(),
        };
        let md = serialize_index_md(&doc);
        let parsed = parse_index_md(&md);
        let reconciled = reconcile_page(parsed, None, None);
        assert!(reconciled.canvas.blocks.is_empty());
        assert_eq!(
            reconciled.title.as_deref(),
            Some("Titre # Sous-titre injecté Paragraphe")
        );
    }

    #[test]
    fn escapes_angle_brackets_strips_md_title_and_preserves_canvas_on_empty_md() {
        let escaped = escape_md_target("https://example.org/q?a=<b>");
        assert!(!escaped.contains('<'));
        assert!(!escaped.contains('>'));
        assert_eq!(
            extract_md_target("[Mon lien](https://example.org/page \"Titre optionnel\")", false),
            Some((Some("Mon lien".to_string()), "https://example.org/page".to_string()))
        );

        let mut canvas = CanvasDoc::default();
        canvas.blocks.insert(
            "b_keep".to_string(),
            CanvasBlock {
                x: 10.0,
                y: 20.0,
                w: 300.0,
                h: None,
                z: 1,
                kind: BlockKind::Text { bg: None },
            },
        );
        let parsed = parse_index_md("# Page\n");
        let reconciled = reconcile_page(parsed, Some(canvas), None);
        assert!(reconciled.canvas.blocks.contains_key("b_keep"));
    }
}
