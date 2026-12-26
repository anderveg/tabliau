use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde::Serialize;
use tauri::http::{header, Response, StatusCode};
use tauri::{AppHandle, Manager, State};
use tabliau_core::assets::{mime_for_asset, sanitize_ext, validate_asset_magic};
use tabliau_core::export::{
    export_to_dir, export_to_zip_file, export_to_zip_writer, suggested_export_filename,
    ExportReport,
};
use tabliau_core::import::{
    import_from_dir, import_from_zip_file, import_from_zip_reader, ImportReport,
};
use tabliau_core::index::{SearchHit, SearchIndex};
use tabliau_core::media::enrich_url as core_enrich_url;
use tabliau_core::model::{BlockKind, NodeMeta, PageDoc, ShareEntry};
use tabliau_core::sync::{sync_with_remote, SyncReport};
use tabliau_core::vault::{default_vault_path, CreatedPage, TreeNode, Vault};

const MAX_TAURI_ASSET_BYTES: usize = 100 * 1024 * 1024;
const MAX_RANGE_CHUNK_BYTES: u64 = 8 * 1024 * 1024;

struct TauriState {
    vault: Vault,
    index: Arc<Mutex<SearchIndex>>,
}

fn resolve_tauri_vault_path(app: &AppHandle) -> PathBuf {
    if let Ok(custom) = std::env::var("TABLIAU_VAULT") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    if let Ok(dir) = app.path().app_data_dir() {
        return dir.join("vault");
    }
    default_vault_path()
}

fn decode_query_value(raw: &str) -> String {
    url::form_urlencoded::parse(format!("v={raw}").as_bytes())
        .next()
        .map(|(_, v)| v.into_owned())
        .unwrap_or_else(|| raw.to_string())
}

fn parse_byte_range(header_val: &str, total: u64) -> Option<(u64, u64)> {
    let spec = header_val.trim().strip_prefix("bytes=")?;
    if spec.contains(',') {
        return None;
    }
    let (start_s, end_s) = spec.split_once('-')?;
    if total == 0 {
        return None;
    }
    if start_s.is_empty() {
        let suffix: u64 = end_s.parse().ok()?;
        if suffix == 0 {
            return None;
        }
        let start = total.saturating_sub(suffix);
        return Some((start, total - 1));
    }
    let start: u64 = start_s.parse().ok()?;
    if start >= total {
        return None;
    }
    let end = if end_s.is_empty() {
        total - 1
    } else {
        end_s.parse::<u64>().ok()?.min(total - 1)
    };
    (start <= end).then_some((start, end))
}

#[tauri::command]
fn tabliau_version() -> &'static str {
    tabliau_core::VERSION
}

#[tauri::command]
async fn list_tree(state: State<'_, TauriState>) -> Result<Vec<TreeNode>, String> {
    let vault = state.vault.clone();
    tauri::async_runtime::spawn_blocking(move || vault.list_tree())
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn create_container(
    state: State<'_, TauriState>,
    parent_rel: Option<String>,
    title: String,
) -> Result<TreeNode, String> {
    let vault = state.vault.clone();
    tauri::async_runtime::spawn_blocking(move || {
        vault.create_container(parent_rel.as_deref(), &title)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())
}


#[tauri::command]
async fn create_page(
    state: State<'_, TauriState>,
    parent_rel: String,
    title: String,
) -> Result<CreatedPage, String> {
    let vault = state.vault.clone();
    let index = state.index.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let created = vault.create_page(&parent_rel, &title)?;
        if let Ok(mut idx) = index.lock() {
            let _ = idx.upsert_page(&created.rel_path, &created.doc);
        }
        Ok::<_, tabliau_core::error::TabliauError>(created)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())
}


#[tauri::command]
async fn load_page(state: State<'_, TauriState>, rel_path: String) -> Result<PageDoc, String> {
    let vault = state.vault.clone();
    tauri::async_runtime::spawn_blocking(move || vault.load_page(&rel_path))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn save_page(
    state: State<'_, TauriState>,
    rel_path: String,
    mut doc: PageDoc,
    durable: Option<bool>,
) -> Result<PageDoc, String> {
    let vault = state.vault.clone();
    let index = state.index.clone();
    let is_durable = durable.unwrap_or(false);
    tauri::async_runtime::spawn_blocking(move || {
        let changed = vault.save_page_durable(&rel_path, &mut doc, is_durable)?;
        if changed {
            if let Ok(mut idx) = index.lock() {
                let _ = idx.upsert_page(&rel_path, &doc);
            }
        }
        Ok::<_, tabliau_core::error::TabliauError>(doc)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())
}


#[tauri::command]
fn decode_base64(input: &str) -> Result<Vec<u8>, String> {
    let max_b64_len = (MAX_TAURI_ASSET_BYTES * 4 / 3) + 64;
    if input.len() > max_b64_len {
        return Err("charge base64 trop volumineuse (limite 100 Mo)".to_string());
    }
    let clean: Vec<u8> = input
        .bytes()
        .filter(|b| !matches!(b, b'\r' | b'\n' | b' ' | b'\t'))
        .collect();
    if clean.is_empty() {
        return Ok(Vec::new());
    }
    if !clean.len().is_multiple_of(4) {
        return Err("base64 invalide (longueur non multiple de 4)".to_string());
    }
    let pad_count = clean.iter().rev().take(2).filter(|&&b| b == b'=').count();
    let data_len = clean.len() - pad_count;
    if clean[..data_len].contains(&b'=') {
        return Err("base64 invalide (padding interne)".to_string());
    }

    let mut out = Vec::with_capacity((clean.len() * 3) / 4);
    let mut buf: u32 = 0;
    let mut bits: u8 = 0;
    for &b in &clean[..data_len] {
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Err("base64 invalide".to_string()),
        };
        buf = (buf << 6) | u32::from(val);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
            buf &= (1 << bits) - 1;
        }
    }
    if buf != 0 {
        return Err("base64 invalide (bits résiduels)".to_string());
    }
    Ok(out)
}

#[tauri::command]
async fn store_page_asset(
    state: State<'_, TauriState>,
    request: tauri::ipc::Request<'_>,
) -> Result<String, String> {
    let (rel_path, ext, bytes) = match request.body() {
        tauri::ipc::InvokeBody::Raw(data) => {
            if data.len() > MAX_TAURI_ASSET_BYTES {
                return Err("fichier trop volumineux (limite 100 Mo)".to_string());
            }
            let rel_raw = request
                .headers()
                .get("x-tabliau-path")
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| "en-tête x-tabliau-path manquant".to_string())?;
            let rel_path = decode_query_value(rel_raw);
            let ext = request
                .headers()
                .get("x-tabliau-ext")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("bin")
                .to_string();
            (rel_path, ext, data.clone())
        }
        tauri::ipc::InvokeBody::Json(val) => {
            let rel_path = val
                .get("relPath")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "champ relPath manquant".to_string())?
                .to_string();
            let ext = val
                .get("ext")
                .and_then(|v| v.as_str())
                .unwrap_or("bin")
                .to_string();
            let b64 = val
                .get("dataBase64")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "champ dataBase64 manquant".to_string())?;
            let decoded = decode_base64(b64)?;
            if decoded.len() > MAX_TAURI_ASSET_BYTES {
                return Err("fichier trop volumineux (limite 100 Mo)".to_string());
            }
            (rel_path, ext, decoded)
        }
    };

    let clean_ext = sanitize_ext(&ext);
    if !validate_asset_magic(&clean_ext, &bytes) {
        return Err("contenu de fichier incompatible avec son extension".to_string());
    }

    let vault = state.vault.clone();
    tauri::async_runtime::spawn_blocking(move || {
        vault.store_page_asset(&rel_path, &bytes, &clean_ext, None)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())
}


#[tauri::command]
async fn enrich_url(
    state: State<'_, TauriState>,
    rel_path: String,
    url: String,
) -> Result<BlockKind, String> {
    let vault = state.vault.clone();
    core_enrich_url(&vault, &rel_path, &url)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn sync_with_server(
    state: State<'_, TauriState>,
    server_url: String,
    token: Option<String>,
) -> Result<SyncReport, String> {
    let vault = state.vault.clone();
    let report = sync_with_remote(&vault, &server_url, token.as_deref())
        .await
        .map_err(|e| e.to_string())?;
    if report.downloaded > 0 || report.deleted_local > 0 {
        let index = state.index.clone();
        let _ = tauri::async_runtime::spawn_blocking(move || {
            if let Ok(mut idx) = index.lock() {
                let _ = idx.rebuild(&vault);
            }
        })
        .await;
    }
    Ok(report)
}

#[tauri::command]
async fn search_pages(
    state: State<'_, TauriState>,
    query: String,
    limit: Option<usize>,
) -> Result<Vec<SearchHit>, String> {
    let index = state.index.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let idx = index.lock().map_err(|_| "index verrouillé".to_string())?;
        idx.search(&query, limit.unwrap_or(25))
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn set_node_sync(
    state: State<'_, TauriState>,
    rel_path: String,
    sync: Option<bool>,
) -> Result<NodeMeta, String> {
    let vault = state.vault.clone();
    tauri::async_runtime::spawn_blocking(move || vault.set_node_sync(&rel_path, sync))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn rename_node(
    state: State<'_, TauriState>,
    rel_path: String,
    title: String,
) -> Result<String, String> {
    let vault = state.vault.clone();
    let index = state.index.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let updated = vault.rename_node(&rel_path, &title)?;
        if let Ok(doc) = vault.load_page(&updated) {
            if let Ok(mut idx) = index.lock() {
                let _ = idx.upsert_page(&updated, &doc);
            }
        }
        Ok::<_, tabliau_core::error::TabliauError>(updated)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())
}


#[derive(Serialize)]
struct VaultInfo {
    vault_path: String,
    vault_id: String,
}

#[tauri::command]
async fn get_vault_info(state: State<'_, TauriState>) -> Result<VaultInfo, String> {
    let vault = state.vault.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let vault_id = vault
            .read_vault_meta()
            .map(|m| m.id)
            .unwrap_or_else(|_| "unknown".to_string());
        Ok::<_, tabliau_core::error::TabliauError>(VaultInfo {
            vault_path: vault.root().display().to_string(),
            vault_id,
        })
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())
}


#[tauri::command]
async fn set_node_sharing(
    state: State<'_, TauriState>,
    rel_path: String,
    shared_with: Vec<ShareEntry>,
) -> Result<NodeMeta, String> {
    let vault = state.vault.clone();
    tauri::async_runtime::spawn_blocking(move || vault.set_node_sharing(&rel_path, shared_with))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn delete_node(state: State<'_, TauriState>, rel_path: String) -> Result<(), String> {
    let vault = state.vault.clone();
    let index = state.index.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let deleted_pages = vault.delete_node(&rel_path)?;
        if let Ok(mut idx) = index.lock() {
            for p in deleted_pages {
                let _ = idx.remove_page(&p);
            }
        }
        Ok::<_, tabliau_core::error::TabliauError>(())
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())
}


#[tauri::command]
async fn gc_vault_assets(state: State<'_, TauriState>) -> Result<usize, String> {
    let vault = state.vault.clone();
    tauri::async_runtime::spawn_blocking(move || vault.gc_all_assets(3600))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
#[tauri::command]
async fn pick_export_folder(app: AppHandle) -> Result<Option<String>, String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.run_on_main_thread(move || {
        let picked = rfd::FileDialog::new()
            .set_title("Choisir le dossier d'export Tabliau")
            .pick_folder()
            .map(|p| p.display().to_string());
        let _ = tx.send(picked);
    })
    .map_err(|e| e.to_string())?;
    rx.await.map_err(|e| e.to_string())
}

#[cfg(any(target_os = "android", target_os = "ios"))]
#[tauri::command]
async fn pick_export_folder(_app: AppHandle) -> Result<Option<String>, String> {
    Ok(None)
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
#[tauri::command]
async fn pick_export_zip_file(
    app: AppHandle,
    default_name: String,
) -> Result<Option<String>, String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.run_on_main_thread(move || {
        let picked = rfd::FileDialog::new()
            .set_title("Enregistrer l'archive Tabliau")
            .set_file_name(&default_name)
            .add_filter("Archive ZIP", &["zip"])
            .save_file()
            .map(|mut p| {
                if p.extension()
                    .and_then(|e| e.to_str())
                    .is_none_or(|ext| !ext.eq_ignore_ascii_case("zip"))
                {
                    p.set_extension("zip");
                }
                p.display().to_string()
            });
        let _ = tx.send(picked);
    })
    .map_err(|e| e.to_string())?;
    rx.await.map_err(|e| e.to_string())
}

#[cfg(any(target_os = "android", target_os = "ios"))]
#[tauri::command]
async fn pick_export_zip_file(
    _app: AppHandle,
    _default_name: String,
) -> Result<Option<String>, String> {
    Ok(None)
}

#[tauri::command]
async fn export_notebooks_to_dir(
    state: State<'_, TauriState>,
    paths: Vec<String>,
    dest_dir: String,
) -> Result<ExportReport, String> {
    let vault = state.vault.clone();
    let dest_for_report = dest_dir.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut report = export_to_dir(&vault, &paths, std::path::Path::new(&dest_dir))?;
        report.destination = Some(dest_for_report);
        Ok::<_, tabliau_core::error::TabliauError>(report)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())
}

#[tauri::command]
async fn export_notebooks_to_zip(
    state: State<'_, TauriState>,
    paths: Vec<String>,
    dest_file: String,
) -> Result<ExportReport, String> {
    let vault = state.vault.clone();
    let dest_for_report = dest_file.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut report = export_to_zip_file(&vault, &paths, std::path::Path::new(&dest_file))?;
        report.destination = Some(dest_for_report);
        Ok::<_, tabliau_core::error::TabliauError>(report)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())
}

#[tauri::command]
async fn export_notebooks_zip_mobile(
    app: AppHandle,
    state: State<'_, TauriState>,
    paths: Vec<String>,
) -> Result<ExportReport, String> {
    let base_dir = app
        .path()
        .download_dir()
        .or_else(|_| app.path().document_dir())
        .or_else(|_| app.path().app_data_dir().map(|d| d.join("exports")))
        .map_err(|e| e.to_string())?;
    let vault = state.vault.clone();
    tauri::async_runtime::spawn_blocking(move || {
        std::fs::create_dir_all(&base_dir)?;
        let filename = suggested_export_filename(&vault, &paths);
        let dest_path = base_dir.join(filename);
        let mut report = export_to_zip_file(&vault, &paths, &dest_path)?;
        report.destination = Some(dest_path.display().to_string());
        Ok::<_, tabliau_core::error::TabliauError>(report)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())
}

#[tauri::command]
async fn export_notebooks_zip_bytes(
    state: State<'_, TauriState>,
    paths: Vec<String>,
) -> Result<tauri::ipc::Response, String> {
    let vault = state.vault.clone();
    let bytes = tauri::async_runtime::spawn_blocking(move || {
        let mut cursor = std::io::Cursor::new(Vec::new());
        export_to_zip_writer(&vault, &paths, &mut cursor)?;
        Ok::<_, tabliau_core::error::TabliauError>(cursor.into_inner())
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())?;
    Ok(tauri::ipc::Response::new(bytes))
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
#[tauri::command]
async fn pick_import_zip_file(app: AppHandle) -> Result<Option<String>, String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.run_on_main_thread(move || {
        let picked = rfd::FileDialog::new()
            .set_title("Choisir une archive Tabliau (.zip)")
            .add_filter("Archive ZIP", &["zip"])
            .pick_file()
            .map(|p| p.display().to_string());
        let _ = tx.send(picked);
    })
    .map_err(|e| e.to_string())?;
    rx.await.map_err(|e| e.to_string())
}

#[cfg(any(target_os = "android", target_os = "ios"))]
#[tauri::command]
async fn pick_import_zip_file(_app: AppHandle) -> Result<Option<String>, String> {
    Ok(None)
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
#[tauri::command]
async fn pick_import_folder(app: AppHandle) -> Result<Option<String>, String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.run_on_main_thread(move || {
        let picked = rfd::FileDialog::new()
            .set_title("Choisir un dossier de carnets à importer")
            .pick_folder()
            .map(|p| p.display().to_string());
        let _ = tx.send(picked);
    })
    .map_err(|e| e.to_string())?;
    rx.await.map_err(|e| e.to_string())
}

#[cfg(any(target_os = "android", target_os = "ios"))]
#[tauri::command]
async fn pick_import_folder(_app: AppHandle) -> Result<Option<String>, String> {
    Ok(None)
}

#[tauri::command]
async fn import_backup_from_zip(
    state: State<'_, TauriState>,
    src_file: String,
) -> Result<ImportReport, String> {
    let vault = state.vault.clone();
    let index = state.index.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let report = import_from_zip_file(&vault, std::path::Path::new(&src_file))?;
        if let Ok(mut idx) = index.lock() {
            let _ = idx.rebuild(&vault);
        }
        Ok::<_, tabliau_core::error::TabliauError>(report)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())
}

#[tauri::command]
async fn import_backup_from_dir(
    state: State<'_, TauriState>,
    src_dir: String,
) -> Result<ImportReport, String> {
    let vault = state.vault.clone();
    let index = state.index.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let report = import_from_dir(&vault, std::path::Path::new(&src_dir))?;
        if let Ok(mut idx) = index.lock() {
            let _ = idx.rebuild(&vault);
        }
        Ok::<_, tabliau_core::error::TabliauError>(report)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())
}

#[tauri::command]
async fn import_backup_zip_bytes(
    state: State<'_, TauriState>,
    request: tauri::ipc::Request<'_>,
) -> Result<ImportReport, String> {
    let bytes = match request.body() {
        tauri::ipc::InvokeBody::Raw(data) => {
            if data.len() > MAX_TAURI_ASSET_BYTES {
                return Err("archive trop volumineuse (limite 100 Mo)".to_string());
            }
            data.clone()
        }
        tauri::ipc::InvokeBody::Json(val) => {
            let b64 = val
                .get("dataBase64")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "champ dataBase64 manquant".to_string())?;
            let decoded = decode_base64(b64)?;
            if decoded.len() > MAX_TAURI_ASSET_BYTES {
                return Err("archive trop volumineuse (limite 100 Mo)".to_string());
            }
            decoded
        }
    };

    let vault = state.vault.clone();
    let index = state.index.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let report = import_from_zip_reader(&vault, std::io::Cursor::new(bytes))?;
        if let Ok(mut idx) = index.lock() {
            let _ = idx.rebuild(&vault);
        }
        Ok::<_, tabliau_core::error::TabliauError>(report)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            let vault_path = resolve_tauri_vault_path(app.handle());
            let vault = Vault::open_or_init(&vault_path)?;
            let mut index = SearchIndex::open(&vault.index_db_path())?;
            vault.ensure_starter_content(&mut index)?;
            index.sync_if_needed(&vault)?;
            app.manage(TauriState {
                vault,
                index: Arc::new(Mutex::new(index)),
            });
            Ok(())
        })
        .register_uri_scheme_protocol("tabliau-asset", |ctx, request| {
            let state = ctx.app_handle().state::<TauriState>();
            let query = request.uri().query().unwrap_or("");
            let mut page_path = None;
            let mut asset = None;
            for (k, v) in url::form_urlencoded::parse(query.as_bytes()) {
                if k == "path" {
                    page_path = Some(v.into_owned());
                } else if k == "asset" {
                    asset = Some(v.into_owned());
                }
            }

            let (Some(rel_path), Some(asset_rel)) = (page_path, asset) else {
                return Response::builder()
                    .status(StatusCode::BAD_REQUEST)
                    .body(Vec::new())
                    .unwrap();
            };

            let Ok(disk_path) = state.vault.resolve_page_asset_path(&rel_path, &asset_rel) else {
                return Response::builder()
                    .status(StatusCode::NOT_FOUND)
                    .body(Vec::new())
                    .unwrap();
            };
            let Ok(mut file) = File::open(&disk_path) else {
                return Response::builder()
                    .status(StatusCode::NOT_FOUND)
                    .body(Vec::new())
                    .unwrap();
            };
            let Ok(meta) = file.metadata() else {
                return Response::builder()
                    .status(StatusCode::INTERNAL_SERVER_ERROR)
                    .body(Vec::new())
                    .unwrap();
            };
            let total = meta.len();
            let mime = mime_for_asset(&asset_rel);
            let csp = if mime == "application/pdf" {
                "default-src 'none'; object-src 'self'; frame-ancestors 'self'"
            } else {
                "default-src 'none'; sandbox"
            };

            if let Some(range_hdr) = request
                .headers()
                .get(header::RANGE)
                .and_then(|v| v.to_str().ok())
            {
                if let Some((start, end)) = parse_byte_range(range_hdr, total) {
                    let capped_end = end.min(start + MAX_RANGE_CHUNK_BYTES - 1);
                    let len = (capped_end - start + 1) as usize;
                    let mut buf = Vec::with_capacity(len);
                    if file.seek(SeekFrom::Start(start)).is_err()
                        || file.take(len as u64).read_to_end(&mut buf).is_err()
                    {
                        return Response::builder()
                            .status(StatusCode::INTERNAL_SERVER_ERROR)
                            .body(Vec::new())
                            .unwrap();
                    }
                    let actual_end = start + buf.len().saturating_sub(1) as u64;
                    return Response::builder()
                        .status(StatusCode::PARTIAL_CONTENT)
                        .header(header::CONTENT_TYPE, mime)
                        .header(header::CACHE_CONTROL, "private, max-age=3600")
                        .header(header::ACCEPT_RANGES, "bytes")
                        .header(header::CONTENT_LENGTH, buf.len().to_string())
                        .header("x-content-type-options", "nosniff")
                        .header(header::CONTENT_SECURITY_POLICY, csp)
                        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
                        .header(
                            header::CONTENT_RANGE,
                            format!("bytes {start}-{actual_end}/{total}"),
                        )
                        .body(buf)
                        .unwrap();
                } else {
                    return Response::builder()
                        .status(StatusCode::RANGE_NOT_SATISFIABLE)
                        .header(header::CONTENT_RANGE, format!("bytes */{total}"))
                        .body(Vec::new())
                        .unwrap();
                }
            }

            if total > MAX_TAURI_ASSET_BYTES as u64 {
                return Response::builder()
                    .status(StatusCode::PAYLOAD_TOO_LARGE)
                    .body(Vec::new())
                    .unwrap();
            }

            let mut bytes = Vec::with_capacity(total as usize);
            if file.read_to_end(&mut bytes).is_err() {
                return Response::builder()
                    .status(StatusCode::INTERNAL_SERVER_ERROR)
                    .body(Vec::new())
                    .unwrap();
            }

            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, mime)
                .header(header::CACHE_CONTROL, "private, max-age=3600")
                .header(header::ACCEPT_RANGES, "bytes")
                .header(header::CONTENT_LENGTH, bytes.len().to_string())
                .header("x-content-type-options", "nosniff")
                .header(header::CONTENT_SECURITY_POLICY, csp)
                .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
                .body(bytes)
                .unwrap()
        })
        .invoke_handler(tauri::generate_handler![
            tabliau_version,
            list_tree,
            create_container,
            create_page,
            load_page,
            save_page,
            store_page_asset,
            enrich_url,
            sync_with_server,
            search_pages,
            set_node_sync,
            set_node_sharing,
            get_vault_info,
            rename_node,
            delete_node,
            gc_vault_assets,
            pick_export_folder,
            pick_export_zip_file,
            export_notebooks_to_dir,
            export_notebooks_to_zip,
            export_notebooks_zip_mobile,
            export_notebooks_zip_bytes,
            pick_import_zip_file,
            pick_import_folder,
            import_backup_from_zip,
            import_backup_from_dir,
            import_backup_zip_bytes,
        ])
        .run(tauri::generate_context!())
        .expect("erreur lors du lancement de Tabliau");
}
