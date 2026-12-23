use thiserror::Error;

/// Erreurs du moteur local-first Tabliau.
#[derive(Debug, Error)]
pub enum TabliauError {
    #[error("erreur d'entrée/sortie : {0}")]
    Io(#[from] std::io::Error),

    #[error("erreur de sérialisation JSON : {0}")]
    Json(#[from] serde_json::Error),

    #[error("erreur de désérialisation TOML : {0}")]
    TomlDe(#[from] toml::de::Error),

    #[error("erreur d'écriture TOML : {0}")]
    TomlSer(#[from] toml::ser::Error),

    #[error("erreur SQLite : {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("élément introuvable : {0}")]
    NotFound(String),

    #[error("chemin invalide : {0}")]
    InvalidPath(String),

    #[error("format invalide : {0}")]
    InvalidFormat(String),
}

pub type Result<T> = std::result::Result<T, TabliauError>;
