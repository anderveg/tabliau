pub mod assets;
pub mod error;
pub mod export;
pub mod fs_atomic;
pub mod import;
pub mod index;
pub mod markdown;
pub mod media;
pub mod model;
pub mod sync;
pub mod users;
pub mod vault;

/// Version du cœur Tabliau issue du `Cargo.toml`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
