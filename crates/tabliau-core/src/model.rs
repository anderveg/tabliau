use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Version du schéma de format Tabliau (Option B).
pub const SCHEMA_VERSION: u32 = 1;

/// Métadonnées globales d'un coffre (`.tabliau/vault.toml`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VaultMeta {
    pub schema_version: u32,
    pub id: String,
    #[serde(default)]
    pub auth_initialized: bool,
}

/// Droit d'accès accordé sur un nœud partagé.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ShareAccess {
    Read,
    Write,
}

/// Entrée de partage associant un nom d'utilisateur à un droit d'accès.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ShareEntry {
    pub username: String,
    pub access: ShareAccess,
}

/// Métadonnées optionnelles d'un nœud (`_node.toml`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NodeMeta {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared_with: Vec<ShareEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<DateTime<Utc>>,
}

/// Position et zoom de la toile infinie.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct Viewport {
    pub x: f64,
    pub y: f64,
    pub zoom: f64,
}

impl Default for Viewport {
    fn default() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            zoom: 1.0,
        }
    }
}

/// Style visuel d'une flèche entre deux blocs.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum EdgeStyle {
    #[default]
    Solid,
    Dashed,
}

/// Flèche orientée reliant deux blocs sur la toile infinie.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CanvasEdge {
    pub id: String,
    pub from: String,
    pub to: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default)]
    pub style: EdgeStyle,
}

/// Document de géométrie 2D (`canvas.json`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CanvasDoc {
    pub schema_version: u32,
    #[serde(default)]
    pub viewport: Viewport,
    #[serde(default)]
    pub blocks: BTreeMap<String, CanvasBlock>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub edges: Vec<CanvasEdge>,
}

impl Default for CanvasDoc {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            viewport: Viewport::default(),
            blocks: BTreeMap::new(),
            edges: Vec::new(),
        }
    }
}

/// Bloc positionné sur la toile infinie.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CanvasBlock {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    #[serde(default)]
    pub h: Option<f64>,
    pub z: i32,
    #[serde(flatten)]
    pub kind: BlockKind,
}

/// Origine d'un bloc vidéo.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum VideoSource {
    Local,
    Remote,
}

/// Variante typée d'un bloc sur la toile.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BlockKind {
    Text {
        #[serde(default)]
        bg: Option<String>,
    },
    Image {
        asset: String,
        #[serde(default)]
        alt: Option<String>,
        #[serde(default)]
        caption: Option<String>,
    },
    Bookmark {
        url: String,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        description: Option<String>,
        #[serde(default)]
        site_name: Option<String>,
        #[serde(default)]
        favicon: Option<String>,
        #[serde(default)]
        thumbnail: Option<String>,
        #[serde(default)]
        fetched_at: Option<DateTime<Utc>>,
    },
    Video {
        source: VideoSource,
        #[serde(default)]
        provider: Option<String>,
        #[serde(default)]
        video_id: Option<String>,
        #[serde(default)]
        url: Option<String>,
        #[serde(default)]
        embed_url: Option<String>,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        thumbnail: Option<String>,
        #[serde(default)]
        asset: Option<String>,
    },
    Pdf {
        asset: String,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        thumbnail: Option<String>,
        #[serde(default)]
        page_count: Option<u32>,
    },
}

/// Représentation réconciliée d'une page en mémoire (`_node.toml` + `index.md` + `canvas.json`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PageDoc {
    pub meta: Option<NodeMeta>,
    pub title: Option<String>,
    pub canvas: CanvasDoc,
    pub markdown_blocks: BTreeMap<String, String>,
}

/// Génère un identifiant ULID stable pour un nœud ou un coffre.
pub fn new_ulid() -> String {
    ulid::Ulid::new().to_string()
}

/// Génère un identifiant de bloc court (`b_<10 chars aléatoires ULID>`).
pub fn new_block_id() -> String {
    let full = new_ulid();
    format!("b_{}", &full[16..26])
}

/// Génère un identifiant de flèche court (`e_<10 chars aléatoires ULID>`).
pub fn new_edge_id() -> String {
    let full = new_ulid();
    format!("e_{}", &full[16..26])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_version_is_one() {
        assert_eq!(SCHEMA_VERSION, 1);
    }

    #[test]
    fn canvas_doc_json_roundtrip_all_block_kinds() {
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
                    caption: Some("Vue v1".to_string()),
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
                    description: Some("Local-first notes".to_string()),
                    site_name: Some("GitHub".to_string()),
                    favicon: Some("assets/fav_48a1c0.png".to_string()),
                    thumbnail: Some("assets/thumb_91b04e2c.jpg".to_string()),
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
                    thumbnail: Some("assets/thumb_yt.jpg".to_string()),
                    asset: None,
                },
            },
        );
        blocks.insert(
            "b_01JGQ3E".to_string(),
            CanvasBlock {
                x: 80.0,
                y: 720.0,
                w: 320.0,
                h: Some(360.0),
                z: 5,
                kind: BlockKind::Pdf {
                    asset: "assets/doc_1234567890ab.pdf".to_string(),
                    title: Some("Cahier des charges.pdf".to_string()),
                    thumbnail: Some("assets/thumb_pdf.png".to_string()),
                    page_count: Some(12),
                },
            },
        );

        let doc = CanvasDoc {
            schema_version: SCHEMA_VERSION,
            viewport: Viewport::default(),
            blocks,
            edges: vec![CanvasEdge {
                id: "e_01JGQ3EDGE".to_string(),
                from: "b_01JGQ3A".to_string(),
                to: "b_01JGQ3B".to_string(),
                label: Some("illustre".to_string()),
                color: None,
                style: EdgeStyle::Dashed,
            }],
        };

        let json = serde_json::to_string_pretty(&doc).expect("serialize canvas.json");
        let parsed: CanvasDoc = serde_json::from_str(&json).expect("deserialize canvas.json");
        assert_eq!(doc, parsed);

        // Rétrocompatibilité : un canvas.json sans champ `edges` se désérialise proprement
        let legacy_json = r#"{"schema_version":1,"viewport":{"x":0,"y":0,"zoom":1},"blocks":{}}"#;
        let legacy: CanvasDoc = serde_json::from_str(legacy_json).expect("legacy canvas.json");
        assert!(legacy.edges.is_empty());
    }

    #[test]
    fn node_meta_toml_roundtrip() {
        let meta = NodeMeta {
            id: new_ulid(),
            title: Some("Architecture Tabliau".to_string()),
            order: Some(10),
            icon: Some("layers".to_string()),
            color: Some("#6366f1".to_string()),
            tags: vec!["architecture".to_string(), "local-first".to_string()],
            sync: None,
            owner: None,
            shared_with: Vec::new(),
            created_at: None,
            updated_at: None,
        };

        let serialized = toml::to_string(&meta).expect("serialize _node.toml");
        let parsed: NodeMeta = toml::from_str(&serialized).expect("deserialize _node.toml");
        assert_eq!(meta, parsed);
    }

    #[test]
    fn block_id_has_expected_prefix_and_length() {
        let id = new_block_id();
        assert!(id.starts_with("b_"));
        assert_eq!(id.len(), 12);
    }

    #[test]
    fn block_ids_are_unique_in_tight_loop() {
        let mut seen = std::collections::HashSet::new();
        for _ in 0..1_000 {
            let id = new_block_id();
            assert!(id.starts_with("b_"));
            assert_eq!(id.len(), 12);
            assert!(seen.insert(id), "collision d'identifiant de bloc détectée");
        }
    }
}
