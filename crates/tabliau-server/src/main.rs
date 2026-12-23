use std::collections::HashMap;
use std::io::SeekFrom;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime};

use axum::{
    body::{Body, Bytes},
    extract::{ConnectInfo, DefaultBodyLimit, Extension, Query, Request, State},
    http::{header, HeaderMap, HeaderValue, StatusCode, Uri},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{delete, get, patch, post},
    Json, Router,
};
use http_body_util::BodyExt;
use rust_embed::RustEmbed;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio_util::io::ReaderStream;
use tower_http::compression::CompressionLayer;
use tabliau_core::assets::mime_for_asset;
use tabliau_core::error::TabliauError;
use tabliau_core::fs_atomic::resolve_safe_rel_path;
use tabliau_core::index::{SearchHit, SearchIndex};
use tabliau_core::media::enrich_url;
use tabliau_core::model::{BlockKind, NodeMeta, PageDoc, ShareAccess, ShareEntry};
use tabliau_core::sync::{build_manifest, is_syncable_rel_path, record_tombstone, SyncManifest};
use tabliau_core::users::{
    authenticate_user_password, create_user, delete_user_checked, ensure_auth_marker_if_users_exist,
    hash_token, is_auth_initialized, load_users_checked, revoke_session_token, set_user_password,
    user_matches_token_hash, CreatedUser, UserPublic, UserRecord, UserRole, UsersLoadState,
};
use tabliau_core::vault::{
    default_vault_path, filter_tree_for_user, CreatedPage, TreeNode, Vault,
};

#[derive(RustEmbed)]
#[folder = "../../apps/web/dist"]
struct WebAssets;

#[derive(Clone, Debug)]
struct UsersCache {
    modified: Option<SystemTime>,
    state: Arc<UsersLoadState>,
}

impl UsersCache {
    fn empty() -> Self {
        Self {
            modified: None,
            state: Arc::new(UsersLoadState::Absent),
        }
    }
}

#[derive(Clone)]
struct AppState {
    vault: Vault,
    index: Arc<Mutex<SearchIndex>>,
    token: Option<String>,
    users_cache: Arc<RwLock<UsersCache>>,
    tree_cache: Arc<RwLock<Option<Arc<Vec<TreeNode>>>>>,
    was_auth_active: Arc<AtomicBool>,
    login_semaphore: Arc<tokio::sync::Semaphore>,
    enrich_semaphore: Arc<tokio::sync::Semaphore>,
    sync_upload_semaphore: Arc<tokio::sync::Semaphore>,
    login_attempts: Arc<Mutex<HashMap<String, Vec<Instant>>>>,
}

fn invalidate_tree_cache(state: &AppState) {
    if let Ok(mut guard) = state.tree_cache.write() {
        *guard = None;
    }
}

fn get_cached_tree(state: &AppState) -> tabliau_core::error::Result<Arc<Vec<TreeNode>>> {
    if let Ok(guard) = state.tree_cache.read() {
        if let Some(tree) = guard.as_ref() {
            return Ok(Arc::clone(tree));
        }
    }
    let fresh = Arc::new(state.vault.list_tree()?);
    if let Ok(mut guard) = state.tree_cache.write() {
        *guard = Some(Arc::clone(&fresh));
    }
    Ok(fresh)
}

fn current_users_mtime(vault: &Vault) -> Option<SystemTime> {
    std::fs::metadata(vault.root().join(".tabliau").join("users.json"))
        .and_then(|m| m.modified())
        .ok()
}

fn get_users_state(state: &AppState) -> Arc<UsersLoadState> {
    let mtime = current_users_mtime(&state.vault);
    if let Ok(guard) = state.users_cache.read() {
        if guard.modified == mtime {
            match (guard.state.as_ref(), mtime) {
                (UsersLoadState::Absent, None)
                | (UsersLoadState::Loaded(_), Some(_))
                | (UsersLoadState::Corrupted(_), Some(_)) => {
                    return Arc::clone(&guard.state);
                }
                _ => {}
            }
        }
    }
    let loaded = Arc::new(load_users_checked(&state.vault));
    if let Ok(mut guard) = state.users_cache.write() {
        guard.modified = mtime;
        guard.state = Arc::clone(&loaded);
    }
    loaded
}

fn invalidate_users_cache(state: &AppState) {
    if let Ok(mut guard) = state.users_cache.write() {
        let loaded = load_users_checked(&state.vault);
        if matches!(&loaded, UsersLoadState::Loaded(u) if !u.is_empty()) {
            state.was_auth_active.store(true, Ordering::Relaxed);
        }
        guard.modified = match &loaded {
            UsersLoadState::Absent => None,
            UsersLoadState::Loaded(_) | UsersLoadState::Corrupted(_) => {
                current_users_mtime(&state.vault)
            }
        };
        guard.state = Arc::new(loaded);
    }
}

fn match_user_in_slice<'a>(users: &'a [UserRecord], token: &str) -> Option<&'a UserRecord> {
    let candidate = hash_token(token.trim());
    let mut matched: Option<&'a UserRecord> = None;
    for user in users {
        if user_matches_token_hash(user, &candidate) {
            matched = Some(user);
        }
    }
    matched
}

#[derive(Clone, Debug)]
struct AuthContext {
    username: String,
    display_name: String,
    role: UserRole,
}

impl AuthContext {
    fn is_admin(&self) -> bool {
        self.role == UserRole::Admin
    }
}

enum ApiError {
    Core(TabliauError),
    Forbidden(&'static str),
}

impl From<TabliauError> for ApiError {
    fn from(value: TabliauError) -> Self {
        Self::Core(value)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, msg) = match self {
            ApiError::Forbidden(m) => (StatusCode::FORBIDDEN, m.to_string()),
            ApiError::Core(TabliauError::NotFound(m)) => (StatusCode::NOT_FOUND, m),
            ApiError::Core(TabliauError::InvalidPath(_))
            | ApiError::Core(TabliauError::InvalidFormat(_)) => {
                (StatusCode::BAD_REQUEST, match self {
                    ApiError::Core(e) => e.to_string(),
                    _ => String::new(),
                })
            }
            ApiError::Core(err) => {
                eprintln!("tabliau-server erreur interne : {err}");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "erreur interne du serveur".to_string(),
                )
            }
        };
        (status, Json(serde_json::json!({ "error": msg }))).into_response()
    }
}

fn constant_time_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    let max_len = ab.len().max(bb.len());
    let mut diff = ab.len() ^ bb.len();
    for i in 0..max_len {
        let x = ab.get(i).copied().unwrap_or(0);
        let y = bb.get(i).copied().unwrap_or(0);
        diff |= usize::from(x ^ y);
    }
    diff == 0
}

async fn auth_middleware(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> Response {
    let path = request.uri().path().to_string();
    if !path.starts_with("/api/") || path == "/api/health" || path == "/api/login" {
        return next.run(request).await;
    }

    let provided_header = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim);

    let provided_cookie = if (path == "/api/assets" && request.method() == axum::http::Method::GET)
        || (path == "/api/logout" && request.method() == axum::http::Method::POST)
    {
        request
            .headers()
            .get(header::COOKIE)
            .and_then(|v| v.to_str().ok())
            .and_then(|raw| {
                raw.split(';').find_map(|part| {
                    let (k, v) = part.trim().split_once('=')?;
                    if k == "tabliau_session" {
                        Some(v.trim().to_string())
                    } else {
                        None
                    }
                })
            })
    } else {
        None
    };

    let candidate = provided_header.or(provided_cookie.as_deref());
    if let Some(tok) = candidate {
        if let Some(expected) = state.token.as_deref() {
            if constant_time_eq(tok, expected) {
                request.extensions_mut().insert(AuthContext {
                    username: "admin".to_string(),
                    display_name: "Administrateur".to_string(),
                    role: UserRole::Admin,
                });
                return next.run(request).await;
            }
        }
    }

    let users_state = get_users_state(&state);
    match users_state.as_ref() {
        UsersLoadState::Corrupted(err) => {
            eprintln!("tabliau-server: .tabliau/users.json corrompu : {err}");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(serde_json::json!({ "error": "configuration utilisateurs corrompue" })),
            )
                .into_response()
        }
        UsersLoadState::Absent => {
            if state.token.is_none() {
                if state.was_auth_active.load(Ordering::Relaxed)
                    || is_auth_initialized(&state.vault)
                {
                    state.was_auth_active.store(true, Ordering::Relaxed);
                    return (
                        StatusCode::SERVICE_UNAVAILABLE,
                        Json(serde_json::json!({
                            "error": "configuration utilisateurs manquante : redémarrez avec TABLIAU_TOKEN=<secret> puis créez un compte administrateur via /api/admin/users"
                        })),
                    )
                        .into_response();
                }
                request.extensions_mut().insert(AuthContext {
                    username: "admin".to_string(),
                    display_name: "Administrateur".to_string(),
                    role: UserRole::Admin,
                });
                next.run(request).await
            } else {
                (
                    StatusCode::UNAUTHORIZED,
                    [(
                        header::WWW_AUTHENTICATE,
                        HeaderValue::from_static("Bearer"),
                    )],
                    Json(serde_json::json!({ "error": "jeton d'authentification requis ou invalide" })),
                )
                    .into_response()
            }
        }
        UsersLoadState::Loaded(users) => {
            if users.is_empty() && state.token.is_none() {
                if state.was_auth_active.load(Ordering::Relaxed)
                    || is_auth_initialized(&state.vault)
                    || state.vault.has_acl_metadata()
                {
                    state.was_auth_active.store(true, Ordering::Relaxed);
                    return (
                        StatusCode::SERVICE_UNAVAILABLE,
                        Json(serde_json::json!({ "error": "aucun utilisateur actif sur un coffre initialisé" })),
                    )
                        .into_response();
                }
                request.extensions_mut().insert(AuthContext {
                    username: "admin".to_string(),
                    display_name: "Administrateur".to_string(),
                    role: UserRole::Admin,
                });
                return next.run(request).await;
            }
            if let Some(tok) = candidate {
                if let Some(user) = match_user_in_slice(users, tok) {
                    request.extensions_mut().insert(AuthContext {
                        username: user.username.clone(),
                        display_name: user.display_name.clone(),
                        role: user.role,
                    });
                    return next.run(request).await;
                }
            }
            (
                StatusCode::UNAUTHORIZED,
                [(
                    header::WWW_AUTHENTICATE,
                    HeaderValue::from_static("Bearer"),
                )],
                Json(serde_json::json!({ "error": "jeton d'authentification requis ou invalide" })),
            )
                .into_response()
        }
    }
}

#[derive(Serialize)]
struct HealthResponse {
    status: &'static str,
    version: &'static str,
    schema_version: u32,
}

async fn health() -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok",
        version: tabliau_core::VERSION,
        schema_version: tabliau_core::model::SCHEMA_VERSION,
    })
}

async fn run_blocking<F, T>(f: F) -> Result<T, ApiError>
where
    F: FnOnce() -> tabliau_core::error::Result<T> + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| {
            ApiError::Core(TabliauError::InvalidFormat(format!("tâche interrompue : {e}")))
        })?
        .map_err(ApiError::Core)
}

fn require_read(vault: &Vault, rel_path: &str, auth: &AuthContext) -> Result<(), ApiError> {
    if auth.is_admin()
        || vault
            .effective_access(rel_path, &auth.username, false)
            .is_some()
    {
        Ok(())
    } else {
        Err(ApiError::Forbidden("accès en lecture refusé sur ce nœud"))
    }
}

fn require_write(vault: &Vault, rel_path: &str, auth: &AuthContext) -> Result<(), ApiError> {
    if auth.is_admin()
        || vault.effective_access(rel_path, &auth.username, false) == Some(ShareAccess::Write)
    {
        Ok(())
    } else {
        Err(ApiError::Forbidden("accès en écriture refusé sur ce nœud"))
    }
}

fn require_owner_or_admin(vault: &Vault, rel_path: &str, auth: &AuthContext) -> Result<(), ApiError> {
    if auth.is_admin() || vault.is_node_owner(rel_path, &auth.username) {
        Ok(())
    } else {
        Err(ApiError::Forbidden(
            "seul le propriétaire ou un administrateur peut administrer ce nœud",
        ))
    }
}

#[derive(Serialize)]
struct MeResponse {
    username: String,
    display_name: String,
    role: UserRole,
    multi_user: bool,
}

fn request_is_https(headers: &HeaderMap) -> bool {
    if std::env::var("TABLIAU_COOKIE_SECURE")
        .ok()
        .is_some_and(|v| matches!(v.trim(), "1" | "true" | "TRUE"))
    {
        return true;
    }
    headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.split(',')
                .next()
                .is_some_and(|p| p.trim().eq_ignore_ascii_case("https"))
        })
}

fn session_cookie_header(token: &str, max_age_secs: u64, secure: bool) -> Option<HeaderValue> {
    if token.contains([';', '\r', '\n']) {
        return None;
    }
    let secure_attr = if secure { "; Secure" } else { "" };
    HeaderValue::from_str(&format!(
        "tabliau_session={token}; HttpOnly; SameSite=Lax; Path=/api/assets; Max-Age={max_age_secs}{secure_attr}"
    ))
    .ok()
}

async fn get_me(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
) -> Response {
    let users_state = get_users_state(&state);
    let has_users = matches!(users_state.as_ref(), UsersLoadState::Loaded(u) if !u.is_empty());
    let multi_user = state.token.is_some() || has_users;
    let body = Json(MeResponse {
        username: auth.username,
        display_name: auth.display_name,
        role: auth.role,
        multi_user,
    });
    if let Some(tok) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim)
    {
        if let Some(cookie) = session_cookie_header(tok, 2_592_000, request_is_https(&headers)) {
            return ([(header::SET_COOKIE, cookie)], body).into_response();
        }
    }
    body.into_response()
}

#[derive(Serialize)]
struct ShareableUser {
    username: String,
    display_name: String,
}

async fn list_shareable_users(State(state): State<AppState>) -> Json<Vec<ShareableUser>> {
    let users_state = get_users_state(&state);
    let list = match users_state.as_ref() {
        UsersLoadState::Loaded(users) => users
            .iter()
            .map(|u| ShareableUser {
                username: u.username.clone(),
                display_name: u.display_name.clone(),
            })
            .collect(),
        _ => Vec::new(),
    };
    Json(list)
}

async fn list_admin_users(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> Result<Json<Vec<UserPublic>>, ApiError> {
    if !auth.is_admin() {
        return Err(ApiError::Forbidden("droits administrateur requis"));
    }
    let users_state = get_users_state(&state);
    let users = match users_state.as_ref() {
        UsersLoadState::Loaded(u) => u.iter().map(UserPublic::from).collect(),
        UsersLoadState::Absent => Vec::new(),
        UsersLoadState::Corrupted(e) => {
            return Err(ApiError::Core(TabliauError::InvalidFormat(e.clone())));
        }
    };
    Ok(Json(users))
}

#[derive(Deserialize)]
struct LoginPayload {
    username: String,
    password: String,
}

#[derive(Serialize)]
struct LoginResponse {
    token: String,
    user: UserPublic,
}

fn is_login_rate_limited(state: &AppState, ip: IpAddr, username: &str) -> bool {
    let uname = username.trim().to_ascii_lowercase();
    let user_key = format!("{ip}:{uname}");
    let ip_key = format!("ip:{ip}");
    let now = Instant::now();
    let window = Duration::from_secs(60);
    let Ok(mut map) = state.login_attempts.lock() else {
        return false;
    };
    let check = |m: &mut HashMap<String, Vec<Instant>>, k: &str, max: usize| -> bool {
        if let Some(entries) = m.get_mut(k) {
            entries.retain(|t| now.duration_since(*t) < window);
            entries.len() >= max
        } else {
            false
        }
    };
    check(&mut map, &user_key, 10) || check(&mut map, &ip_key, 60)
}

fn record_login_failure(state: &AppState, ip: IpAddr, username: &str) {
    let uname = username.trim().to_ascii_lowercase();
    let now = Instant::now();
    let window = Duration::from_secs(60);
    let Ok(mut map) = state.login_attempts.lock() else {
        return;
    };
    if map.len() > 4096 {
        map.retain(|_, ts| ts.iter().any(|t| now.duration_since(*t) < window));
        if map.len() > 4096 {
            map.clear();
        }
    }
    for key in [format!("{ip}:{uname}"), format!("ip:{ip}")] {
        let entries = map.entry(key).or_default();
        entries.retain(|t| now.duration_since(*t) < window);
        entries.push(now);
    }
}

fn reset_login_failures(state: &AppState, ip: IpAddr, username: &str) {
    let uname = username.trim().to_ascii_lowercase();
    if let Ok(mut map) = state.login_attempts.lock() {
        map.remove(&format!("{ip}:{uname}"));
        map.remove(&format!("ip:{ip}"));
    }
}

async fn post_login(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(payload): Json<LoginPayload>,
) -> Response {
    if matches!(get_users_state(&state).as_ref(), UsersLoadState::Corrupted(_)) {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({ "error": "configuration utilisateurs corrompue" })),
        )
            .into_response();
    }
    if payload.password.len() > 256 {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "mot de passe trop long (max 256 octets)" })),
        )
            .into_response();
    }
    let ip = addr.ip();
    if is_login_rate_limited(&state, ip, &payload.username) {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            [(header::RETRY_AFTER, HeaderValue::from_static("60"))],
            Json(serde_json::json!({ "error": "trop de tentatives de connexion, réessayez dans 1 minute" })),
        )
            .into_response();
    }
    let Ok(Ok(_permit)) =
        tokio::time::timeout(Duration::from_secs(5), state.login_semaphore.acquire()).await
    else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({ "error": "serveur occupé" })),
        )
            .into_response();
    };
    let state_clone = state.clone();
    let uname_for_rl = payload.username.clone();
    let res = tokio::task::spawn_blocking(move || {
        let out = authenticate_user_password(&state_clone.vault, &payload.username, &payload.password)?;
        if out.is_some() {
            invalidate_users_cache(&state_clone);
        }
        Ok::<_, TabliauError>(out)
    })
    .await;

    match res {
        Ok(Ok(Some((user, token)))) => {
            reset_login_failures(&state, ip, &uname_for_rl);
            let cookie = session_cookie_header(&token, 2_592_000, request_is_https(&headers));
            let payload = Json(LoginResponse {
                token,
                user: UserPublic::from(&user),
            });
            if let Some(c) = cookie {
                (StatusCode::OK, [(header::SET_COOKIE, c)], payload).into_response()
            } else {
                (StatusCode::OK, payload).into_response()
            }
        }
        Ok(Ok(None)) => {
            record_login_failure(&state, ip, &uname_for_rl);
            (
                StatusCode::UNAUTHORIZED,
                Json(serde_json::json!({ "error": "identifiant ou mot de passe invalide" })),
            )
                .into_response()
        }
        Ok(Err(e)) => ApiError::Core(e).into_response(),
        Err(e) => ApiError::Core(TabliauError::InvalidFormat(format!("tâche interrompue : {e}")))
            .into_response(),
    }
}

async fn post_logout(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim)
        .map(str::to_string);
    let cookie_tok = headers
        .get(header::COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(|raw| {
            raw.split(';').find_map(|part| {
                let (k, v) = part.trim().split_once('=')?;
                if k == "tabliau_session" {
                    Some(v.trim().to_string())
                } else {
                    None
                }
            })
        });
    if let Some(tok) = bearer.or(cookie_tok).filter(|s| !s.is_empty()) {
        let state_clone = state.clone();
        run_blocking(move || {
            if revoke_session_token(&state_clone.vault, &tok)? {
                invalidate_users_cache(&state_clone);
            }
            Ok(())
        })
        .await?;
    }
    if let Some(clear_cookie) = session_cookie_header("", 0, request_is_https(&headers)) {
        return Ok((StatusCode::NO_CONTENT, [(header::SET_COOKIE, clear_cookie)]).into_response());
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[derive(Deserialize)]
struct CreateUserPayload {
    username: String,
    display_name: String,
    role: UserRole,
    #[serde(default)]
    password: Option<String>,
}

async fn create_admin_user(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(payload): Json<CreateUserPayload>,
) -> Result<Json<CreatedUser>, ApiError> {
    if !auth.is_admin() {
        return Err(ApiError::Forbidden("droits administrateur requis"));
    }
    let state_clone = state.clone();
    let created = run_blocking(move || {
        let created = create_user(
            &state_clone.vault,
            &payload.username,
            &payload.display_name,
            payload.role,
            payload.password.as_deref(),
        )?;
        invalidate_users_cache(&state_clone);
        Ok(created)
    })
    .await?;
    Ok(Json(created))
}

#[derive(Deserialize)]
struct SetPasswordPayload {
    id: String,
    password: String,
}

async fn patch_admin_user_password(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(payload): Json<SetPasswordPayload>,
) -> Result<StatusCode, ApiError> {
    if !auth.is_admin() {
        return Err(ApiError::Forbidden("droits administrateur requis"));
    }
    let state_clone = state.clone();
    run_blocking(move || {
        set_user_password(&state_clone.vault, &payload.id, &payload.password)?;
        invalidate_users_cache(&state_clone);
        Ok(())
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct IdQuery {
    id: String,
}

#[derive(Deserialize)]
struct GcQuery {
    min_age_secs: Option<u64>,
}

async fn post_admin_gc(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(query): Query<GcQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if !auth.is_admin() {
        return Err(ApiError::Forbidden("droits administrateur requis"));
    }
    let min_age = query.min_age_secs.unwrap_or(3600);
    let vault = state.vault.clone();
    let removed = run_blocking(move || vault.gc_all_assets(min_age)).await?;
    Ok(Json(serde_json::json!({ "removed": removed })))
}

async fn delete_admin_user(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(query): Query<IdQuery>,
) -> Result<StatusCode, ApiError> {
    if !auth.is_admin() {
        return Err(ApiError::Forbidden("droits administrateur requis"));
    }
    let state_clone = state.clone();
    let has_global = state.token.is_some();
    run_blocking(move || {
        delete_user_checked(&state_clone.vault, &query.id, has_global)?;
        invalidate_users_cache(&state_clone);
        invalidate_tree_cache(&state_clone);
        Ok(())
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn get_tree(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let state_clone = state.clone();
    let tree = run_blocking(move || {
        let full = get_cached_tree(&state_clone)?;
        if auth.is_admin() {
            Ok((*full).clone())
        } else {
            let uname = auth.username.trim().to_ascii_lowercase();
            Ok(filter_tree_for_user((*full).clone(), &uname, None))
        }
    })
    .await?;

    let json = serde_json::to_string(&tree)
        .map_err(|e| ApiError::Core(TabliauError::Json(e)))?;
    let digest = hash_token(&json);
    let etag_str = format!("\"{}\"", &digest[..16]);
    let etag = HeaderValue::from_str(&etag_str)
        .unwrap_or_else(|_| HeaderValue::from_static("\"tree\""));

    if headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|inm| inm == etag_str)
    {
        return Ok((
            StatusCode::NOT_MODIFIED,
            [
                (header::ETAG, etag),
                (header::CACHE_CONTROL, HeaderValue::from_static("private, no-cache")),
                (header::VARY, HeaderValue::from_static("Authorization")),
            ],
            Body::empty(),
        )
            .into_response());
    }

    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, HeaderValue::from_static("application/json")),
            (header::ETAG, etag),
            (header::CACHE_CONTROL, HeaderValue::from_static("private, no-cache")),
            (header::VARY, HeaderValue::from_static("Authorization")),
        ],
        json,
    )
        .into_response())
}

#[derive(Deserialize)]
struct CreateContainerPayload {
    parent_rel: Option<String>,
    title: String,
}

async fn create_container(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(payload): Json<CreateContainerPayload>,
) -> Result<Json<TreeNode>, ApiError> {
    if let Some(parent) = payload.parent_rel.as_deref().filter(|s| !s.trim().is_empty()) {
        require_write(&state.vault, parent, &auth)?;
    }
    let state_clone = state.clone();
    let owner = auth.username.clone();
    let is_admin = auth.is_admin();
    let mut node = run_blocking(move || {
        let mut node = state_clone
            .vault
            .create_container(payload.parent_rel.as_deref(), &payload.title)?;
        if !is_admin {
            let _ = state_clone.vault.set_node_owner(&node.rel_path, &owner);
            node.owner = Some(owner);
        }
        invalidate_tree_cache(&state_clone);
        Ok(node)
    })
    .await?;
    if !auth.is_admin() && node.owner.is_none() {
        node.owner = Some(auth.username);
    }
    Ok(Json(node))
}

#[derive(Deserialize)]
struct CreatePagePayload {
    parent_rel: String,
    title: String,
}

async fn create_page(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(payload): Json<CreatePagePayload>,
) -> Result<Json<CreatedPage>, ApiError> {
    if !payload.parent_rel.trim().is_empty() {
        require_write(&state.vault, &payload.parent_rel, &auth)?;
    }
    let owner = auth.username.clone();
    let is_admin = auth.is_admin();
    let created = run_blocking(move || {
        let mut created = state.vault.create_page(&payload.parent_rel, &payload.title)?;
        if !is_admin {
            if let Some(meta) = created.doc.meta.as_mut() {
                meta.owner = Some(owner);
            }
            state.vault.save_page(&created.rel_path, &mut created.doc)?;
        }
        if let Ok(mut idx) = state.index.lock() {
            let _ = idx.upsert_page(&created.rel_path, &created.doc);
        }
        invalidate_tree_cache(&state);
        Ok(created)
    })
    .await?;
    Ok(Json(created))
}

#[derive(Deserialize)]
struct PathQuery {
    path: String,
}

async fn get_page(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(query): Query<PathQuery>,
) -> Result<Json<PageDoc>, ApiError> {
    require_read(&state.vault, &query.path, &auth)?;
    let vault = state.vault.clone();
    Ok(Json(run_blocking(move || vault.load_page(&query.path)).await?))
}

async fn put_page(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(query): Query<PathQuery>,
    Json(mut doc): Json<PageDoc>,
) -> Result<Json<PageDoc>, ApiError> {
    require_write(&state.vault, &query.path, &auth)?;
    let saved = run_blocking(move || {
        // Ne jamais accepter d'altération des champs d'autorité via PUT /api/page
        let prev_meta = state.vault.load_node_meta(&query.path)?;
        let had_meta = prev_meta.is_some();
        let prev_title = prev_meta.as_ref().and_then(|p| p.title.clone());
        if let Some(prev) = prev_meta {
            let meta = doc.meta.get_or_insert_with(|| prev.clone());
            meta.id = prev.id;
            meta.owner = prev.owner;
            meta.shared_with = prev.shared_with;
            meta.sync = prev.sync;
            meta.created_at = prev.created_at;
        } else if let Some(meta) = doc.meta.as_mut() {
            meta.owner = None;
            meta.shared_with.clear();
            meta.sync = None;
        }
        state.vault.save_page(&query.path, &mut doc)?;
        if let Ok(mut idx) = state.index.lock() {
            let _ = idx.upsert_page(&query.path, &doc);
        }
        let new_title = doc.meta.as_ref().and_then(|m| m.title.as_deref());
        if !had_meta || prev_title.as_deref() != new_title {
            invalidate_tree_cache(&state);
        }
        Ok(doc)
    })
    .await?;
    Ok(Json(saved))
}

#[derive(Deserialize)]
struct SetNodeSyncPayload {
    path: String,
    sync: Option<bool>,
}

async fn patch_node_sync(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(payload): Json<SetNodeSyncPayload>,
) -> Result<Json<NodeMeta>, ApiError> {
    require_owner_or_admin(&state.vault, &payload.path, &auth)?;
    let state_clone = state.clone();
    let meta = run_blocking(move || {
        let meta = state_clone.vault.set_node_sync(&payload.path, payload.sync)?;
        invalidate_tree_cache(&state_clone);
        Ok(meta)
    })
    .await?;
    Ok(Json(meta))
}

#[derive(Deserialize)]
struct ShareNodePayload {
    path: String,
    shared_with: Vec<ShareEntry>,
}

async fn patch_node_share(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(payload): Json<ShareNodePayload>,
) -> Result<Json<NodeMeta>, ApiError> {
    require_owner_or_admin(&state.vault, &payload.path, &auth)?;
    let users_state = get_users_state(&state);
    if let UsersLoadState::Loaded(users) = users_state.as_ref() {
        if !users.is_empty() {
            for entry in &payload.shared_with {
                let uname = entry.username.trim();
                if !uname.is_empty()
                    && !users
                        .iter()
                        .any(|u| u.username.eq_ignore_ascii_case(uname))
                {
                    return Err(ApiError::Core(TabliauError::InvalidFormat(format!(
                        "utilisateur inconnu : {uname}"
                    ))));
                }
            }
        }
    }
    let state_clone = state.clone();
    let meta = run_blocking(move || {
        let meta = state_clone
            .vault
            .set_node_sharing(&payload.path, payload.shared_with)?;
        invalidate_tree_cache(&state_clone);
        Ok(meta)
    })
    .await?;
    Ok(Json(meta))
}

#[derive(Deserialize)]
struct RenameNodePayload {
    path: String,
    title: String,
}

#[derive(Serialize)]
struct RenameNodeResponse {
    rel_path: String,
    title: String,
}

async fn patch_node_rename(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(payload): Json<RenameNodePayload>,
) -> Result<Json<RenameNodeResponse>, ApiError> {
    require_owner_or_admin(&state.vault, &payload.path, &auth)?;
    let res = run_blocking(move || {
        let rel_path = state.vault.rename_node(&payload.path, &payload.title)?;
        if let Ok(doc) = state.vault.load_page(&rel_path) {
            if let Ok(mut idx) = state.index.lock() {
                let _ = idx.upsert_page(&rel_path, &doc);
            }
        }
        invalidate_tree_cache(&state);
        Ok(RenameNodeResponse {
            rel_path,
            title: tabliau_core::markdown::sanitize_title(&payload.title),
        })
    })
    .await?;
    Ok(Json(res))
}

async fn delete_node_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(query): Query<PathQuery>,
) -> Result<StatusCode, ApiError> {
    require_owner_or_admin(&state.vault, &query.path, &auth)?;
    run_blocking(move || {
        let deleted_pages = state.vault.delete_node(&query.path)?;
        if let Ok(mut idx) = state.index.lock() {
            for p in deleted_pages {
                let _ = idx.remove_page(&p);
            }
        }
        invalidate_tree_cache(&state);
        Ok(())
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct UploadAssetQuery {
    path: String,
    ext: Option<String>,
}

#[derive(Serialize)]
struct AssetResponse {
    asset: String,
}

async fn upload_asset(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(query): Query<UploadAssetQuery>,
    body: Bytes,
) -> Result<Json<AssetResponse>, ApiError> {
    require_write(&state.vault, &query.path, &auth)?;
    let vault = state.vault.clone();
    let asset = run_blocking(move || {
        let raw_ext = query.ext.as_deref().unwrap_or("bin");
        let clean_ext = tabliau_core::assets::sanitize_ext(raw_ext);
        if !tabliau_core::assets::validate_asset_magic(&clean_ext, &body) {
            return Err(TabliauError::InvalidFormat(format!(
                "contenu incompatible avec l'extension .{clean_ext}"
            )));
        }
        vault.store_page_asset(&query.path, &body, &clean_ext, None)
    })
    .await?;
    Ok(Json(AssetResponse { asset }))
}

#[derive(Deserialize)]
struct ReadAssetQuery {
    path: String,
    asset: String,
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

async fn get_asset(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(query): Query<ReadAssetQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    require_read(&state.vault, &query.path, &auth)?;
    let vault = state.vault.clone();
    let asset_name = query.asset.clone();
    let disk_path =
        run_blocking(move || vault.resolve_page_asset_path(&query.path, &query.asset)).await?;

    let mut file = tokio::fs::File::open(&disk_path)
        .await
        .map_err(|e| ApiError::Core(TabliauError::Io(e)))?;
    let total = file
        .metadata()
        .await
        .map_err(|e| ApiError::Core(TabliauError::Io(e)))?
        .len();

    let mime_str = mime_for_asset(&asset_name);
    let mime = HeaderValue::from_static(mime_str);
    let auth_active = state.token.is_some()
        || matches!(get_users_state(&state).as_ref(), UsersLoadState::Loaded(u) if !u.is_empty())
        || is_auth_initialized(&state.vault);
    let cache = if auth_active {
        HeaderValue::from_static("private, no-store")
    } else {
        HeaderValue::from_static("public, max-age=31536000, immutable")
    };
    let vary = if auth_active {
        HeaderValue::from_static("Authorization")
    } else {
        HeaderValue::from_static("Accept-Encoding")
    };
    let nosniff = HeaderValue::from_static("nosniff");
    let csp = if mime_str == "application/pdf" {
        HeaderValue::from_static("default-src 'none'; object-src 'self'; frame-ancestors 'self'")
    } else {
        HeaderValue::from_static("default-src 'none'; sandbox")
    };

    if let Some(range_hdr) = headers.get(header::RANGE).and_then(|v| v.to_str().ok()) {
        if let Some((start, end)) = parse_byte_range(range_hdr, total) {
            let len = end - start + 1;
            file.seek(SeekFrom::Start(start))
                .await
                .map_err(|e| ApiError::Core(TabliauError::Io(e)))?;
            let stream = ReaderStream::new(file.take(len));
            return Ok((
                StatusCode::PARTIAL_CONTENT,
                [
                    (header::CONTENT_TYPE, mime),
                    (header::CACHE_CONTROL, cache),
                    (header::VARY, vary),
                    (header::ACCEPT_RANGES, HeaderValue::from_static("bytes")),
                    (
                        header::CONTENT_RANGE,
                        HeaderValue::from_str(&format!("bytes {start}-{end}/{total}"))
                            .unwrap_or_else(|_| HeaderValue::from_static("bytes 0-0/0")),
                    ),
                    (header::CONTENT_LENGTH, HeaderValue::from(len)),
                    (header::X_CONTENT_TYPE_OPTIONS, nosniff),
                    (header::CONTENT_SECURITY_POLICY, csp),
                ],
                Body::from_stream(stream),
            )
                .into_response());
        } else {
            return Ok((
                StatusCode::RANGE_NOT_SATISFIABLE,
                [(
                    header::CONTENT_RANGE,
                    HeaderValue::from_str(&format!("bytes */{total}"))
                        .unwrap_or_else(|_| HeaderValue::from_static("bytes */0")),
                )],
                Body::empty(),
            )
                .into_response());
        }
    }

    let stream = ReaderStream::new(file);
    let etag_str = format!("\"{asset_name}-{total}\"");
    let etag = HeaderValue::from_str(&etag_str)
        .unwrap_or_else(|_| HeaderValue::from_static("\"asset\""));
    if headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|inm| inm == etag_str)
    {
        return Ok((
            StatusCode::NOT_MODIFIED,
            [
                (header::ETAG, etag),
                (header::CACHE_CONTROL, cache),
                (header::VARY, vary),
            ],
            Body::empty(),
        )
            .into_response());
    }
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, mime),
            (header::ETAG, etag),
            (header::CACHE_CONTROL, cache),
            (header::VARY, vary),
            (header::ACCEPT_RANGES, HeaderValue::from_static("bytes")),
            (header::CONTENT_LENGTH, HeaderValue::from(total)),
            (header::X_CONTENT_TYPE_OPTIONS, nosniff),
            (header::CONTENT_SECURITY_POLICY, csp),
        ],
        Body::from_stream(stream),
    )
        .into_response())
}

#[derive(Deserialize)]
struct EnrichPayload {
    path: String,
    url: String,
}

async fn post_enrich(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(payload): Json<EnrichPayload>,
) -> Result<Json<BlockKind>, ApiError> {
    require_write(&state.vault, &payload.path, &auth)?;
    let Ok(Ok(_permit)) =
        tokio::time::timeout(Duration::from_secs(10), state.enrich_semaphore.acquire()).await
    else {
        return Err(ApiError::Core(TabliauError::InvalidFormat(
            "trop d'enrichissements simultanés, réessayez".to_string(),
        )));
    };
    let block = enrich_url(&state.vault, &payload.path, &payload.url).await?;
    Ok(Json(block))
}

#[derive(Deserialize)]
struct SearchQuery {
    q: String,
    limit: Option<usize>,
}

fn collect_allowed_page_paths(nodes: &[TreeNode], out: &mut std::collections::HashSet<String>) {
    for node in nodes {
        if node.kind == tabliau_core::vault::NodeKind::Page {
            out.insert(node.rel_path.clone());
        }
        collect_allowed_page_paths(&node.children, out);
    }
}

async fn search_pages(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(query): Query<SearchQuery>,
) -> Result<Json<Vec<SearchHit>>, ApiError> {
    let limit = query.limit.unwrap_or(25).clamp(1, 200);
    let hits = run_blocking(move || {
        if auth.is_admin() {
            let idx = state
                .index
                .lock()
                .map_err(|_| TabliauError::InvalidFormat("index verrouillé".to_string()))?;
            return idx.search(&query.q, limit);
        }

        let uname = auth.username.trim().to_ascii_lowercase();
        let full_tree = get_cached_tree(&state)?;
        let user_tree = filter_tree_for_user((*full_tree).clone(), &uname, None);
        let mut allowed_paths = std::collections::HashSet::new();
        collect_allowed_page_paths(&user_tree, &mut allowed_paths);
        if allowed_paths.is_empty() {
            return Ok(Vec::new());
        }

        const BATCH_SIZE: usize = 500;
        const MAX_SCAN_OFFSET: usize = 50_000;
        let mut offset = 0usize;
        let mut results = Vec::with_capacity(limit);

        while results.len() < limit && offset < MAX_SCAN_OFFSET {
            let batch = {
                let idx = state
                    .index
                    .lock()
                    .map_err(|_| TabliauError::InvalidFormat("index verrouillé".to_string()))?;
                idx.search_with_offset(&query.q, BATCH_SIZE, offset)?
            };
            let batch_len = batch.len();
            for hit in batch {
                if allowed_paths.contains(&hit.rel_path) {
                    results.push(hit);
                    if results.len() >= limit {
                        break;
                    }
                }
            }
            if batch_len < BATCH_SIZE {
                break;
            }
            offset += BATCH_SIZE;
        }
        Ok(results)
    })
    .await?;
    Ok(Json(hits))
}

async fn get_sync_manifest(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> Result<Json<SyncManifest>, ApiError> {
    if !auth.is_admin() {
        return Err(ApiError::Forbidden("synchronisation réservée aux administrateurs"));
    }
    let vault = state.vault.clone();
    Ok(Json(run_blocking(move || build_manifest(&vault)).await?))
}

async fn get_sync_file(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(query): Query<PathQuery>,
) -> Result<Response, ApiError> {
    if !auth.is_admin() {
        return Err(ApiError::Forbidden("synchronisation réservée aux administrateurs"));
    }
    let vault = state.vault.clone();
    let disk_path = run_blocking(move || {
        if !is_syncable_rel_path(&query.path) {
            return Err(TabliauError::InvalidPath(query.path));
        }
        let disk_path = resolve_safe_rel_path(vault.root(), &query.path)?;
        if !disk_path.is_file() {
            return Err(TabliauError::NotFound(query.path));
        }
        Ok(disk_path)
    })
    .await?;

    let file = tokio::fs::File::open(&disk_path)
        .await
        .map_err(|e| ApiError::Core(TabliauError::Io(e)))?;
    let total = file
        .metadata()
        .await
        .map_err(|e| ApiError::Core(TabliauError::Io(e)))?
        .len();
    let stream = ReaderStream::new(file);
    Ok((
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/octet-stream"),
            ),
            (header::CONTENT_LENGTH, HeaderValue::from(total)),
        ],
        Body::from_stream(stream),
    )
        .into_response())
}

const MAX_SYNC_UPLOAD_BYTES: u64 = 100 * 1024 * 1024;

async fn put_sync_file(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(query): Query<PathQuery>,
    mut body: Body,
) -> Result<StatusCode, ApiError> {
    if !auth.is_admin() {
        return Err(ApiError::Forbidden("synchronisation réservée aux administrateurs"));
    }
    let Ok(Ok(_permit)) =
        tokio::time::timeout(Duration::from_secs(15), state.sync_upload_semaphore.acquire()).await
    else {
        return Err(ApiError::Core(TabliauError::InvalidFormat(
            "trop de transferts de synchronisation simultanés".to_string(),
        )));
    };

    let rel_path = query.path.clone();
    let disk_path = {
        let vault_root = state.vault.root().to_path_buf();
        let rel = rel_path.clone();
        run_blocking(move || {
            if !is_syncable_rel_path(&rel) {
                return Err(TabliauError::InvalidPath(rel));
            }
            resolve_safe_rel_path(&vault_root, &rel)
        })
        .await?
    };

    let parent = disk_path
        .parent()
        .ok_or_else(|| ApiError::Core(TabliauError::InvalidPath(rel_path.clone())))?;
    tokio::fs::create_dir_all(parent)
        .await
        .map_err(|e| ApiError::Core(TabliauError::Io(e)))?;

    let tmp_name = format!(
        ".{}.tabliau.tmp.{}",
        disk_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("sync"),
        tabliau_core::model::new_ulid()
    );
    let tmp_path = parent.join(tmp_name);
    let mut total_written: u64 = 0;

    let stream_res: std::result::Result<(), ApiError> = async {
        let mut file = tokio::fs::File::create(&tmp_path)
            .await
            .map_err(|e| ApiError::Core(TabliauError::Io(e)))?;
        while let Some(frame_res) = body.frame().await {
            let frame = frame_res.map_err(|e| {
                ApiError::Core(TabliauError::InvalidFormat(format!("flux interrompu : {e}")))
            })?;
            if let Ok(chunk) = frame.into_data() {
                total_written = total_written.saturating_add(chunk.len() as u64);
                if total_written > MAX_SYNC_UPLOAD_BYTES {
                    return Err(ApiError::Core(TabliauError::InvalidFormat(
                        "fichier trop volumineux (limite 100 Mo)".to_string(),
                    )));
                }
                file.write_all(&chunk)
                    .await
                    .map_err(|e| ApiError::Core(TabliauError::Io(e)))?;
            }
        }
        file.flush()
            .await
            .map_err(|e| ApiError::Core(TabliauError::Io(e)))?;
        file.sync_all()
            .await
            .map_err(|e| ApiError::Core(TabliauError::Io(e)))?;
        Ok(())
    }
    .await;

    if let Err(err) = stream_res {
        let _ = tokio::fs::remove_file(&tmp_path).await;
        return Err(err);
    }
    if let Err(err) = tokio::fs::rename(&tmp_path, &disk_path).await {
        let _ = tokio::fs::remove_file(&tmp_path).await;
        return Err(ApiError::Core(TabliauError::Io(err)));
    }

    if rel_path.ends_with("index.md") || rel_path.ends_with("_node.toml") {
        let state_clone = state.clone();
        run_blocking(move || {
            if let Some(page_rel) = std::path::Path::new(&rel_path)
                .parent()
                .and_then(|p| p.to_str())
                .filter(|s| !s.is_empty())
            {
                if state_clone.vault.root().join(page_rel).join("index.md").exists() {
                    if let Ok(doc) = state_clone.vault.load_page(page_rel) {
                        if let Ok(mut idx) = state_clone.index.lock() {
                            let _ = idx.upsert_page(page_rel, &doc);
                        }
                    }
                }
            }
            invalidate_tree_cache(&state_clone);
            Ok(())
        })
        .await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn delete_sync_file(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(query): Query<PathQuery>,
) -> Result<StatusCode, ApiError> {
    if !auth.is_admin() {
        return Err(ApiError::Forbidden("synchronisation réservée aux administrateurs"));
    }
    run_blocking(move || {
        if !is_syncable_rel_path(&query.path) {
            return Err(TabliauError::InvalidPath(query.path));
        }
        let disk_path = resolve_safe_rel_path(state.vault.root(), &query.path)?;
        if disk_path.is_file() {
            std::fs::remove_file(&disk_path)?;
        }
        record_tombstone(&state.vault, &query.path)?;
        if query.path.ends_with("index.md") {
            if let Some(page_rel) = std::path::Path::new(&query.path)
                .parent()
                .and_then(|p| p.to_str())
                .filter(|s| !s.is_empty())
            {
                if let Ok(mut idx) = state.index.lock() {
                    let _ = idx.remove_page(page_rel);
                }
            }
        }
        invalidate_tree_cache(&state);
        Ok(())
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

fn static_mime(path: &str) -> &'static str {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".html") {
        "text/html; charset=utf-8"
    } else if lower.ends_with(".js") || lower.ends_with(".mjs") {
        "application/javascript; charset=utf-8"
    } else if lower.ends_with(".css") {
        "text/css; charset=utf-8"
    } else if lower.ends_with(".json") {
        "application/json; charset=utf-8"
    } else if lower.ends_with(".svg") {
        "image/svg+xml"
    } else if lower.ends_with(".webmanifest") {
        "application/manifest+json; charset=utf-8"
    } else {
        mime_for_asset(path)
    }
}

const SPA_HTML_CSP: &str = "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob: https:; media-src 'self' blob: https:; frame-src 'self' https://www.youtube-nocookie.com https://player.vimeo.com https://geo.dailymotion.com https:; connect-src 'self' http://127.0.0.1:* http://localhost:*; object-src 'self'; base-uri 'self'; frame-ancestors 'none'";

async fn serve_spa(headers: HeaderMap, uri: Uri) -> Response {
    let path = uri.path();
    if path.starts_with("/api/") {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "route API introuvable" })),
        )
            .into_response();
    }

    let req_path = path.trim_start_matches('/');
    let candidate = if req_path.is_empty() {
        "index.html"
    } else {
        req_path
    };

    if let Some(asset) = WebAssets::get(candidate) {
        let mime = HeaderValue::from_static(static_mime(candidate));
        let is_hashed = candidate.starts_with("assets/");
        let is_html = candidate.ends_with(".html");
        let cache = if is_hashed {
            HeaderValue::from_static("public, max-age=31536000, immutable")
        } else {
            HeaderValue::from_static("no-cache")
        };
        let nosniff = HeaderValue::from_static("nosniff");
        if is_hashed {
            let etag_str = format!("\"{candidate}\"");
            if let Ok(etag) = HeaderValue::from_str(&etag_str) {
                if headers
                    .get(header::IF_NONE_MATCH)
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|inm| inm == etag_str)
                {
                    return (
                        StatusCode::NOT_MODIFIED,
                        [(header::ETAG, etag), (header::CACHE_CONTROL, cache)],
                        Body::empty(),
                    )
                        .into_response();
                }
                return (
                    [
                        (header::CONTENT_TYPE, mime),
                        (header::ETAG, etag),
                        (header::CACHE_CONTROL, cache),
                        (header::X_CONTENT_TYPE_OPTIONS, nosniff),
                    ],
                    asset.data.into_owned(),
                )
                    .into_response();
            }
        }
        if is_html {
            return (
                [
                    (header::CONTENT_TYPE, mime),
                    (header::CACHE_CONTROL, cache),
                    (header::X_CONTENT_TYPE_OPTIONS, nosniff),
                    (
                        header::REFERRER_POLICY,
                        HeaderValue::from_static("strict-origin-when-cross-origin"),
                    ),
                    (header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY")),
                    (
                        header::CONTENT_SECURITY_POLICY,
                        HeaderValue::from_static(SPA_HTML_CSP),
                    ),
                ],
                asset.data.into_owned(),
            )
                .into_response();
        }
        return (
            [
                (header::CONTENT_TYPE, mime),
                (header::CACHE_CONTROL, cache),
                (header::X_CONTENT_TYPE_OPTIONS, nosniff),
            ],
            asset.data.into_owned(),
        )
            .into_response();
    }

    // Ne jamais renvoyer index.html pour un fichier statique/chunk manquant portant une extension
    if req_path
        .rsplit('/')
        .next()
        .is_some_and(|seg| seg.contains('.'))
    {
        return (StatusCode::NOT_FOUND, "ressource introuvable").into_response();
    }

    if let Some(index) = WebAssets::get("index.html") {
        let mime = HeaderValue::from_static("text/html; charset=utf-8");
        let cache = HeaderValue::from_static("no-cache");
        return (
            [
                (header::CONTENT_TYPE, mime),
                (header::CACHE_CONTROL, cache),
                (
                    header::X_CONTENT_TYPE_OPTIONS,
                    HeaderValue::from_static("nosniff"),
                ),
                (
                    header::REFERRER_POLICY,
                    HeaderValue::from_static("strict-origin-when-cross-origin"),
                ),
                (header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY")),
                (
                    header::CONTENT_SECURITY_POLICY,
                    HeaderValue::from_static(SPA_HTML_CSP),
                ),
            ],
            index.data.into_owned(),
        )
            .into_response();
    }

    StatusCode::NOT_FOUND.into_response()
}

fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/api/health", get(health))
        .route("/api/login", post(post_login))
        .route("/api/logout", post(post_logout))
        .route("/api/me", get(get_me))
        .route("/api/users", get(list_shareable_users))
        .route(
            "/api/admin/users",
            get(list_admin_users)
                .post(create_admin_user)
                .delete(delete_admin_user),
        )
        .route("/api/admin/users/password", patch(patch_admin_user_password))
        .route("/api/admin/gc", post(post_admin_gc))
        .route("/api/tree", get(get_tree))
        .route("/api/containers", post(create_container))
        .route("/api/pages", post(create_page))
        .route("/api/page", get(get_page).put(put_page))
        .route("/api/node/sync", patch(patch_node_sync))
        .route("/api/node/share", patch(patch_node_share))
        .route("/api/node/rename", patch(patch_node_rename))
        .route("/api/node", delete(delete_node_handler))
        .route(
            "/api/assets",
            get(get_asset)
                .post(upload_asset)
                .layer(DefaultBodyLimit::max(100 * 1024 * 1024)),
        )
        .route("/api/enrich", post(post_enrich))
        .route("/api/search", get(search_pages))
        .route("/api/sync/manifest", get(get_sync_manifest))
        .route(
            "/api/sync/file",
            get(get_sync_file)
                .put(put_sync_file)
                .delete(delete_sync_file)
                .layer(DefaultBodyLimit::max(100 * 1024 * 1024)),
        )
        .fallback(serve_spa)
        .layer(CompressionLayer::new())
        .layer(middleware::from_fn_with_state(state.clone(), auth_middleware))
        .with_state(state)
}

#[tokio::main]
async fn main() {
    let vault_path = default_vault_path();
    let vault = Vault::open_or_init(&vault_path).expect("impossible d'ouvrir le coffre Tabliau");
    let mut index =
        SearchIndex::open(&vault.index_db_path()).expect("impossible d'ouvrir l'index FTS5");
    vault
        .ensure_starter_content(&mut index)
        .expect("impossible d'initialiser le contenu de départ");
    index
        .rebuild(&vault)
        .expect("impossible de reconstruire l'index FTS5");

    let token = std::env::var("TABLIAU_TOKEN")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    ensure_auth_marker_if_users_exist(&vault);
    let initial_auth_active = is_auth_initialized(&vault)
        || matches!(load_users_checked(&vault), UsersLoadState::Loaded(u) if !u.is_empty())
        || vault.has_acl_metadata();
    if initial_auth_active
        && matches!(load_users_checked(&vault), UsersLoadState::Absent)
        && token.is_none()
    {
        eprintln!(
            "tabliau-server : coffre verrouillé sans .tabliau/users.json ni TABLIAU_TOKEN. Pour récupérer l'accès, redémarrez avec TABLIAU_TOKEN=<secret> puis créez un administrateur via /api/admin/users."
        );
    }

    let state = AppState {
        vault,
        index: Arc::new(Mutex::new(index)),
        token,
        users_cache: Arc::new(RwLock::new(UsersCache::empty())),
        tree_cache: Arc::new(RwLock::new(None)),
        was_auth_active: Arc::new(AtomicBool::new(initial_auth_active)),
        login_semaphore: Arc::new(tokio::sync::Semaphore::new(4)),
        enrich_semaphore: Arc::new(tokio::sync::Semaphore::new(4)),
        sync_upload_semaphore: Arc::new(tokio::sync::Semaphore::new(4)),
        login_attempts: Arc::new(Mutex::new(HashMap::new())),
    };

    let host: IpAddr = std::env::var("TABLIAU_HOST")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or_else(|| IpAddr::from([127, 0, 0, 1]));

    let port: u16 = std::env::var("TABLIAU_PORT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(3030);

    let app = build_router(state);

    let addr = SocketAddr::from((host, port));
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .expect("impossible d'ouvrir le port d'écoute");

    println!(
        "tabliau-server en écoute sur http://{addr} (coffre : {})",
        vault_path.display()
    );
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
    .expect("erreur serveur axum");
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;
    use tabliau_core::model::CanvasDoc;
    use tabliau_core::sync::sync_with_remote;

    async fn spawn_test_server(token: Option<&str>) -> (String, tempfile::TempDir, Vault) {
        let tmp = tempdir().unwrap();
        let vault = Vault::open_or_init(tmp.path()).unwrap();
        let mut index = SearchIndex::open(&vault.index_db_path()).unwrap();
        vault.ensure_starter_content(&mut index).unwrap();
        index.rebuild(&vault).unwrap();

        ensure_auth_marker_if_users_exist(&vault);
        let initial_auth_active = is_auth_initialized(&vault)
            || matches!(load_users_checked(&vault), UsersLoadState::Loaded(u) if !u.is_empty())
            || vault.has_acl_metadata();

        let state = AppState {
            vault: vault.clone(),
            index: Arc::new(Mutex::new(index)),
            token: token.map(str::to_string),
            users_cache: Arc::new(RwLock::new(UsersCache::empty())),
            tree_cache: Arc::new(RwLock::new(None)),
            was_auth_active: Arc::new(AtomicBool::new(initial_auth_active)),
            login_semaphore: Arc::new(tokio::sync::Semaphore::new(4)),
            enrich_semaphore: Arc::new(tokio::sync::Semaphore::new(4)),
            sync_upload_semaphore: Arc::new(tokio::sync::Semaphore::new(4)),
            login_attempts: Arc::new(Mutex::new(HashMap::new())),
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(
                listener,
                build_router(state).into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .unwrap();
        });
        (format!("http://{addr}"), tmp, vault)
    }

    #[tokio::test]
    async fn api_404_and_invalid_page_paths_return_expected_statuses() {
        let (base, _tmp, _vault) = spawn_test_server(None).await;
        let client = reqwest::Client::new();

        let r_api = client.get(format!("{base}/api/nope")).send().await.unwrap();
        assert_eq!(r_api.status(), StatusCode::NOT_FOUND);

        let r_static = client
            .get(format!("{base}/assets/missing.js"))
            .send()
            .await
            .unwrap();
        assert_eq!(r_static.status(), StatusCode::NOT_FOUND);

        let doc = PageDoc {
            meta: None,
            title: Some("X".to_string()),
            canvas: CanvasDoc::default(),
            markdown_blocks: Default::default(),
        };
        let r_tabliau = client
            .put(format!("{base}/api/page?path=.tabliau"))
            .json(&doc)
            .send()
            .await
            .unwrap();
        assert_eq!(r_tabliau.status(), StatusCode::BAD_REQUEST);

        let r_empty = client
            .put(format!("{base}/api/page?path="))
            .json(&doc)
            .send()
            .await
            .unwrap();
        assert_eq!(r_empty.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn auth_and_asset_range_headers_are_enforced() {
        let (base, _tmp, vault) = spawn_test_server(Some("secret-token")).await;
        let nb = vault.create_container(None, "Media").unwrap();
        let page = vault.create_page(&nb.rel_path, "Clip").unwrap();
        let asset_rel = vault
            .store_page_asset(&page.rel_path, b"0123456789", "mp4", None)
            .unwrap();

        let client = reqwest::Client::new();
        let unauth = client.get(format!("{base}/api/tree")).send().await.unwrap();
        assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            unauth.headers().get(header::WWW_AUTHENTICATE).unwrap(),
            "Bearer"
        );

        let ok_tree = client
            .get(format!("{base}/api/tree"))
            .bearer_auth("secret-token")
            .send()
            .await
            .unwrap();
        assert_eq!(ok_tree.status(), StatusCode::OK);

        let asset_url = format!(
            "{base}/api/assets?path={}&asset={}",
            url::form_urlencoded::byte_serialize(page.rel_path.as_bytes()).collect::<String>(),
            url::form_urlencoded::byte_serialize(asset_rel.as_bytes()).collect::<String>()
        );
        let partial = client
            .get(&asset_url)
            .bearer_auth("secret-token")
            .header(header::RANGE, "bytes=2-5")
            .send()
            .await
            .unwrap();
        assert_eq!(partial.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            partial.headers().get(header::CACHE_CONTROL).unwrap(),
            "private, no-store"
        );
        assert_eq!(
            partial.headers().get(header::X_CONTENT_TYPE_OPTIONS).unwrap(),
            "nosniff"
        );
        assert_eq!(partial.bytes().await.unwrap().as_ref(), b"2345");

        let bad_range = client
            .get(&asset_url)
            .bearer_auth("secret-token")
            .header(header::RANGE, "bytes=999-1000")
            .send()
            .await
            .unwrap();
        assert_eq!(bad_range.status(), StatusCode::RANGE_NOT_SATISFIABLE);
    }

    #[tokio::test]
    async fn sync_rejects_mismatched_nonempty_vaults_and_syncs_matching_ones() {
        let (base, _tmp, server_vault) = spawn_test_server(Some("tok")).await;
        let snb = server_vault.create_container(None, "Serveur").unwrap();
        server_vault.create_page(&snb.rel_path, "Existante").unwrap();

        // Un coffre local vide adopte le vault_id distant et récupère le contenu de départ + serveur
        let local_tmp = tempdir().unwrap();
        let local_vault = Vault::open_or_init(local_tmp.path()).unwrap();
        let report = sync_with_remote(&local_vault, &base, Some("tok"))
            .await
            .unwrap();
        assert!(report.downloaded > 0);

        // Un autre coffre non vide (avec contenu utilisateur) et un vault_id différent doit être rejeté
        let other_tmp = tempdir().unwrap();
        let other_vault = Vault::open_or_init(other_tmp.path()).unwrap();
        let nb = other_vault.create_container(None, "Autre").unwrap();
        other_vault.create_page(&nb.rel_path, "Conflit").unwrap();
        assert!(sync_with_remote(&other_vault, &base, Some("tok"))
            .await
            .is_err());
    }

    #[tokio::test]
    async fn node_sync_rename_delete_and_selective_sync_work_end_to_end() {
        let (base, _tmp, _server_vault) = spawn_test_server(Some("tok")).await;
        let client = reqwest::Client::new();

        let nb: TreeNode = client
            .post(format!("{base}/api/containers"))
            .bearer_auth("tok")
            .json(&serde_json::json!({ "parent_rel": null, "title": "Perso" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();

        let sync_res = client
            .patch(format!("{base}/api/node/sync"))
            .bearer_auth("tok")
            .json(&serde_json::json!({ "path": nb.rel_path, "sync": false }))
            .send()
            .await
            .unwrap();
        assert_eq!(sync_res.status(), StatusCode::OK);

        let ren_res = client
            .patch(format!("{base}/api/node/rename"))
            .bearer_auth("tok")
            .json(&serde_json::json!({ "path": nb.rel_path, "title": "Journal privé" }))
            .send()
            .await
            .unwrap();
        assert_eq!(ren_res.status(), StatusCode::OK);

        let tree: Vec<TreeNode> = client
            .get(format!("{base}/api/tree"))
            .bearer_auth("tok")
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let found = tree.iter().find(|n| n.rel_path == nb.rel_path).unwrap();
        assert_eq!(found.title, "Journal privé");
        assert!(!found.effective_sync);

        let del_res = client
            .delete(format!(
                "{base}/api/node?path={}",
                url::form_urlencoded::byte_serialize(nb.rel_path.as_bytes()).collect::<String>()
            ))
            .bearer_auth("tok")
            .send()
            .await
            .unwrap();
        assert_eq!(del_res.status(), StatusCode::NO_CONTENT);

        let tree_after: Vec<TreeNode> = client
            .get(format!("{base}/api/tree"))
            .bearer_auth("tok")
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(tree_after.iter().all(|n| n.rel_path != nb.rel_path));
    }

    #[tokio::test]
    async fn admin_users_and_node_sharing_acl_work_end_to_end() {
        let (base, _tmp, _vault) = spawn_test_server(Some("admin-tok")).await;
        let client = reqwest::Client::new();

        let created: CreatedUser = client
            .post(format!("{base}/api/admin/users"))
            .bearer_auth("admin-tok")
            .json(&serde_json::json!({
                "username": "alice",
                "display_name": "Alice",
                "role": "user"
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();

        let alice_me: serde_json::Value = client
            .get(format!("{base}/api/me"))
            .bearer_auth(&created.token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(alice_me["role"], "user");

        // Un non-admin ne peut pas accéder à /api/admin/users
        let forbidden = client
            .get(format!("{base}/api/admin/users"))
            .bearer_auth(&created.token)
            .send()
            .await
            .unwrap();
        assert_eq!(forbidden.status(), StatusCode::FORBIDDEN);

        // Sans partage, Alice ne voit pas le carnet Bienvenue
        let tree_before: Vec<TreeNode> = client
            .get(format!("{base}/api/tree"))
            .bearer_auth(&created.token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(tree_before.is_empty());

        // L'admin partage le carnet en lecture seule avec Alice
        let share_res = client
            .patch(format!("{base}/api/node/share"))
            .bearer_auth("admin-tok")
            .json(&serde_json::json!({
                "path": "bienvenue",
                "shared_with": [{ "username": "alice", "access": "read" }]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(share_res.status(), StatusCode::OK);

        let tree_shared: Vec<TreeNode> = client
            .get(format!("{base}/api/tree"))
            .bearer_auth(&created.token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(tree_shared.len(), 1);
        let page_path = &tree_shared[0].children[0].rel_path;

        // Alice peut lire la page mais pas la modifier
        let read_res = client
            .get(format!("{base}/api/page?path={page_path}"))
            .bearer_auth(&created.token)
            .send()
            .await
            .unwrap();
        assert_eq!(read_res.status(), StatusCode::OK);
        let doc: PageDoc = read_res.json().await.unwrap();

        let write_denied = client
            .put(format!("{base}/api/page?path={page_path}"))
            .bearer_auth(&created.token)
            .json(&doc)
            .send()
            .await
            .unwrap();
        assert_eq!(write_denied.status(), StatusCode::FORBIDDEN);

        // Passage en écriture : Alice peut enregistrer
        client
            .patch(format!("{base}/api/node/share"))
            .bearer_auth("admin-tok")
            .json(&serde_json::json!({
                "path": "bienvenue",
                "shared_with": [{ "username": "alice", "access": "write" }]
            }))
            .send()
            .await
            .unwrap();

        let write_ok = client
            .put(format!("{base}/api/page?path={page_path}"))
            .bearer_auth(&created.token)
            .json(&doc)
            .send()
            .await
            .unwrap();
        assert_eq!(write_ok.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn sync_routes_reject_non_admin_users() {
        let (base, _tmp, _vault) = spawn_test_server(Some("admin-tok")).await;
        let client = reqwest::Client::new();

        let created: CreatedUser = client
            .post(format!("{base}/api/admin/users"))
            .bearer_auth("admin-tok")
            .json(&serde_json::json!({
                "username": "eve",
                "display_name": "Eve",
                "role": "user"
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();

        assert_eq!(
            client
                .get(format!("{base}/api/sync/manifest"))
                .bearer_auth(&created.token)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            client
                .get(format!("{base}/api/sync/file?path=bienvenue/_node.toml"))
                .bearer_auth(&created.token)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            client
                .put(format!("{base}/api/sync/file?path=bienvenue/_node.toml"))
                .bearer_auth(&created.token)
                .body("hijack")
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            client
                .delete(format!("{base}/api/sync/file?path=bienvenue/_node.toml"))
                .bearer_auth(&created.token)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
    }

    #[tokio::test]
    async fn corrupted_users_json_fails_closed() {
        let (base, tmp, _vault) = spawn_test_server(None).await;
        std::fs::write(tmp.path().join(".tabliau/users.json"), "not valid json [").unwrap();
        let client = reqwest::Client::new();

        assert_eq!(
            client.get(format!("{base}/api/me")).send().await.unwrap().status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(
            client.get(format!("{base}/api/tree")).send().await.unwrap().status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
    }

    #[tokio::test]
    async fn put_page_cannot_hijack_meta_and_write_user_cannot_admin_node() {
        let (base, _tmp, vault) = spawn_test_server(Some("admin-tok")).await;
        let client = reqwest::Client::new();

        let created: CreatedUser = client
            .post(format!("{base}/api/admin/users"))
            .bearer_auth("admin-tok")
            .json(&serde_json::json!({
                "username": "alice",
                "display_name": "Alice",
                "role": "user"
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();

        client
            .patch(format!("{base}/api/node/share"))
            .bearer_auth("admin-tok")
            .json(&serde_json::json!({
                "path": "bienvenue/premiere-toile",
                "shared_with": [{ "username": "alice", "access": "write" }]
            }))
            .send()
            .await
            .unwrap();

        let mut doc: PageDoc = client
            .get(format!("{base}/api/page?path=bienvenue/premiere-toile"))
            .bearer_auth(&created.token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();

        if let Some(meta) = doc.meta.as_mut() {
            meta.owner = Some("alice".to_string());
            meta.sync = Some(false);
            meta.shared_with.clear();
        }
        let put_res = client
            .put(format!("{base}/api/page?path=bienvenue/premiere-toile"))
            .bearer_auth(&created.token)
            .json(&doc)
            .send()
            .await
            .unwrap();
        assert_eq!(put_res.status(), StatusCode::OK);

        let disk_meta = vault.load_node_meta("bienvenue/premiere-toile").unwrap().unwrap();
        assert_eq!(disk_meta.owner, None);
        assert_eq!(disk_meta.sync, None);
        assert_eq!(disk_meta.shared_with.len(), 1);

        // Non-owner en écriture ne peut ni partager, ni renommer, ni désactiver synchro, ni supprimer
        assert_eq!(
            client
                .patch(format!("{base}/api/node/share"))
                .bearer_auth(&created.token)
                .json(&serde_json::json!({ "path": "bienvenue/premiere-toile", "shared_with": [] }))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            client
                .patch(format!("{base}/api/node/rename"))
                .bearer_auth(&created.token)
                .json(&serde_json::json!({ "path": "bienvenue/premiere-toile", "title": "Pirate" }))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            client
                .patch(format!("{base}/api/node/sync"))
                .bearer_auth(&created.token)
                .json(&serde_json::json!({ "path": "bienvenue/premiere-toile", "sync": false }))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            client
                .delete(format!("{base}/api/node?path=bienvenue/premiere-toile"))
                .bearer_auth(&created.token)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
    }

    #[tokio::test]
    async fn password_login_logout_and_admin_password_update() {
        let (base, _tmp, _vault) = spawn_test_server(Some("admin-tok")).await;
        let client = reqwest::Client::new();

        let created: CreatedUser = client
            .post(format!("{base}/api/admin/users"))
            .bearer_auth("admin-tok")
            .json(&serde_json::json!({
                "username": "claire",
                "display_name": "Claire",
                "role": "user",
                "password": "initial-password"
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(created.user.has_password);

        // Mauvais mot de passe -> 401
        assert_eq!(
            client
                .post(format!("{base}/api/login"))
                .json(&serde_json::json!({ "username": "claire", "password": "wrong" }))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );

        // Login valide -> token de session
        let login_res: serde_json::Value = client
            .post(format!("{base}/api/login"))
            .json(&serde_json::json!({ "username": "claire", "password": "initial-password" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let session_tok = login_res["token"].as_str().unwrap().to_string();
        assert_eq!(login_res["user"]["username"], "claire");

        // Accès à /api/me avec le jeton de session
        let me_res = client
            .get(format!("{base}/api/me"))
            .bearer_auth(&session_tok)
            .send()
            .await
            .unwrap();
        assert_eq!(me_res.status(), StatusCode::OK);

        // Mise à jour du mot de passe par l'admin
        let pw_res = client
            .patch(format!("{base}/api/admin/users/password"))
            .bearer_auth("admin-tok")
            .json(&serde_json::json!({ "id": created.user.id, "password": "updated-password" }))
            .send()
            .await
            .unwrap();
        assert_eq!(pw_res.status(), StatusCode::NO_CONTENT);

        assert_eq!(
            client
                .post(format!("{base}/api/login"))
                .json(&serde_json::json!({ "username": "claire", "password": "initial-password" }))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );

        // L'ancienne session est révoquée dès la mise à jour du mot de passe (B-03)
        assert_eq!(
            client
                .get(format!("{base}/api/me"))
                .bearer_auth(&session_tok)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );

        // Nouveau login avec le nouveau mot de passe, puis logout
        let login2: serde_json::Value = client
            .post(format!("{base}/api/login"))
            .json(&serde_json::json!({ "username": "claire", "password": "updated-password" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let session_tok2 = login2["token"].as_str().unwrap().to_string();

        let logout_res = client
            .post(format!("{base}/api/logout"))
            .bearer_auth(&session_tok2)
            .send()
            .await
            .unwrap();
        assert_eq!(logout_res.status(), StatusCode::NO_CONTENT);

        assert_eq!(
            client
                .get(format!("{base}/api/me"))
                .bearer_auth(&session_tok2)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );
    }

    #[tokio::test]
    async fn missing_users_json_on_initialized_vault_fails_closed() {
        let (base, tmp, _vault) = spawn_test_server(None).await;
        let client = reqwest::Client::new();

        // Premier démarrage sans users.json ni TABLIAU_TOKEN -> admin initial autorisé
        let created: CreatedUser = client
            .post(format!("{base}/api/admin/users"))
            .json(&serde_json::json!({
                "username": "alice",
                "display_name": "Alice",
                "role": "admin"
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(created.user.username, "alice");

        // Suppression accidentelle de users.json -> 503 Service Unavailable (fail-closed)
        std::fs::remove_file(tmp.path().join(".tabliau").join("users.json")).unwrap();
        assert_eq!(
            client.get(format!("{base}/api/me")).send().await.unwrap().status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(
            client.get(format!("{base}/api/tree")).send().await.unwrap().status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
    }

    #[tokio::test]
    async fn recreate_deleted_user_does_not_inherit_old_shares_and_reset_revokes_session() {
        let (base, _tmp, _vault) = spawn_test_server(Some("admin-tok")).await;
        let client = reqwest::Client::new();

        let bob: CreatedUser = client
            .post(format!("{base}/api/admin/users"))
            .bearer_auth("admin-tok")
            .json(&serde_json::json!({
                "username": "bob",
                "display_name": "Bob",
                "role": "user",
                "password": "bob-password-1"
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();

        assert_eq!(
            client
                .patch(format!("{base}/api/node/share"))
                .bearer_auth("admin-tok")
                .json(&serde_json::json!({
                    "path": "bienvenue/premiere-toile",
                    "shared_with": [{ "username": "bob", "access": "read" }]
                }))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );

        let login_res: serde_json::Value = client
            .post(format!("{base}/api/login"))
            .json(&serde_json::json!({ "username": "bob", "password": "bob-password-1" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let bob_session = login_res["token"].as_str().unwrap().to_string();

        // Reset mot de passe révoque la session existante (B-03)
        assert_eq!(
            client
                .patch(format!("{base}/api/admin/users/password"))
                .bearer_auth("admin-tok")
                .json(&serde_json::json!({ "id": bob.user.id, "password": "bob-password-2" }))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            client
                .get(format!("{base}/api/me"))
                .bearer_auth(&bob_session)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );

        // Suppression + recréation de bob -> ne récupère pas le partage (B-02)
        assert_eq!(
            client
                .delete(format!("{base}/api/admin/users?id={}", bob.user.id))
                .bearer_auth("admin-tok")
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::NO_CONTENT
        );
        let bob2: CreatedUser = client
            .post(format!("{base}/api/admin/users"))
            .bearer_auth("admin-tok")
            .json(&serde_json::json!({
                "username": "bob",
                "display_name": "Bob 2",
                "role": "user"
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let tree_bob2: Vec<TreeNode> = client
            .get(format!("{base}/api/tree"))
            .bearer_auth(&bob2.token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(tree_bob2.is_empty());
    }

    #[tokio::test]
    async fn multi_user_assets_are_private_with_vary_and_login_is_rate_limited() {
        let (base, _tmp, _vault) = spawn_test_server(None).await;
        let client = reqwest::Client::new();

        let admin: CreatedUser = client
            .post(format!("{base}/api/admin/users"))
            .json(&serde_json::json!({
                "username": "boss",
                "display_name": "Boss",
                "role": "admin",
                "password": "boss-password"
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();

        let upload = client
            .post(format!("{base}/api/assets?path=bienvenue/premiere-toile&ext=png"))
            .bearer_auth(&admin.token)
            .body(vec![137, 80, 78, 71, 13, 10, 26, 10])
            .send()
            .await
            .unwrap();
        let uploaded: serde_json::Value = upload.json().await.unwrap();
        let asset_name = uploaded["asset"].as_str().unwrap();

        // B-04 : en multi-utilisateurs sans TABLIAU_TOKEN, Cache-Control: private, no-store + Vary: Authorization
        let asset_res = client
            .get(format!(
                "{base}/api/assets?path=bienvenue/premiere-toile&asset={asset_name}"
            ))
            .bearer_auth(&admin.token)
            .send()
            .await
            .unwrap();
        assert_eq!(asset_res.status(), StatusCode::OK);
        assert_eq!(
            asset_res.headers().get(header::CACHE_CONTROL).unwrap(),
            "private, no-store"
        );
        assert_eq!(
            asset_res.headers().get(header::VARY).unwrap(),
            "Authorization"
        );
        let etag = asset_res
            .headers()
            .get(header::ETAG)
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        let not_mod = client
            .get(format!(
                "{base}/api/assets?path=bienvenue/premiere-toile&asset={asset_name}"
            ))
            .bearer_auth(&admin.token)
            .header(header::IF_NONE_MATCH, etag)
            .send()
            .await
            .unwrap();
        assert_eq!(not_mod.status(), StatusCode::NOT_MODIFIED);

        // B-08 : ?token= dans l'URL est rejeté (401), tandis que le cookie HttpOnly tabliau_session fonctionne (200)
        assert_eq!(
            client
                .get(format!(
                    "{base}/api/assets?path=bienvenue/premiere-toile&asset={asset_name}&token={}",
                    admin.token
                ))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            client
                .get(format!(
                    "{base}/api/assets?path=bienvenue/premiere-toile&asset={asset_name}"
                ))
                .header(header::COOKIE, format!("tabliau_session={}", admin.token))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );

        // B-07 : rate-limit après 10 tentatives sur un même identifiant -> 429
        for _ in 0..10 {
            let st = client
                .post(format!("{base}/api/login"))
                .json(&serde_json::json!({ "username": "ratelimit-user", "password": "wrong" }))
                .send()
                .await
                .unwrap()
                .status();
            assert_eq!(st, StatusCode::UNAUTHORIZED);
        }
        let limited = client
            .post(format!("{base}/api/login"))
            .json(&serde_json::json!({ "username": "ratelimit-user", "password": "wrong" }))
            .send()
            .await
            .unwrap();
        assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);

        // B-25 : mot de passe > 256 octets rejeté (400) ; connexion valide sur boss non bloquée
        let too_long = "x".repeat(300);
        assert_eq!(
            client
                .post(format!("{base}/api/login"))
                .json(&serde_json::json!({ "username": "boss", "password": too_long }))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            client
                .post(format!("{base}/api/login"))
                .json(&serde_json::json!({ "username": "boss", "password": "boss-password" }))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
    }

    #[tokio::test]
    async fn root_security_headers_joint_auth_wipe_and_deep_search_pool() {
        let (base, tmp, vault) = spawn_test_server(None).await;
        let client = reqwest::Client::new();

        // B-27 : en-têtes de sécurité présents sur / et /index.html
        let root_res = client.get(format!("{base}/")).send().await.unwrap();
        assert_eq!(root_res.status(), StatusCode::OK);
        assert_eq!(
            root_res.headers().get(header::X_CONTENT_TYPE_OPTIONS).unwrap(),
            "nosniff"
        );
        assert_eq!(
            root_res.headers().get(header::X_FRAME_OPTIONS).unwrap(),
            "DENY"
        );
        assert!(root_res.headers().contains_key(header::REFERRER_POLICY));
        assert!(root_res.headers().contains_key(header::CONTENT_SECURITY_POLICY));

        // Créer admin + alice, puis créer 205 pages privées + 1 page partagée avec alice
        let _admin: CreatedUser = client
            .post(format!("{base}/api/admin/users"))
            .json(&serde_json::json!({
                "username": "boss",
                "display_name": "Boss",
                "role": "admin"
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let alice: CreatedUser = client
            .post(format!("{base}/api/admin/users"))
            .bearer_auth(&_admin.token)
            .json(&serde_json::json!({
                "username": "alice",
                "display_name": "Alice",
                "role": "user"
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();

        vault.create_container(None, "Prive").unwrap();
        for i in 0..205 {
            let p = vault.create_page("prive", &format!("Note {i}")).unwrap();
            let mut doc = p.doc;
            doc.canvas.blocks.insert(
                "b1".to_string(),
                tabliau_core::model::CanvasBlock {
                    x: 0.0,
                    y: 0.0,
                    w: 320.0,
                    h: None,
                    z: 1,
                    kind: BlockKind::Text { bg: None },
                },
            );
            doc.markdown_blocks
                .insert("b1".to_string(), "motclef commun motclef".to_string());
            let put_res = client
                .put(format!("{base}/api/page?path={}", p.rel_path))
                .bearer_auth(&_admin.token)
                .json(&doc)
                .send()
                .await
                .unwrap();
            assert_eq!(put_res.status(), StatusCode::OK);
        }
        let shared = vault.create_page("bienvenue", "Cible Alice").unwrap();
        let mut sdoc = shared.doc;
        sdoc.canvas.blocks.insert(
            "b1".to_string(),
            tabliau_core::model::CanvasBlock {
                x: 0.0,
                y: 0.0,
                w: 320.0,
                h: None,
                z: 1,
                kind: BlockKind::Text { bg: None },
            },
        );
        sdoc.markdown_blocks
            .insert("b1".to_string(), "motclef cible".to_string());
        let put_shared = client
            .put(format!("{base}/api/page?path={}", shared.rel_path))
            .bearer_auth(&_admin.token)
            .json(&sdoc)
            .send()
            .await
            .unwrap();
        assert_eq!(put_shared.status(), StatusCode::OK);
        assert_eq!(
            client
                .patch(format!("{base}/api/node/share"))
                .bearer_auth(&_admin.token)
                .json(&serde_json::json!({
                    "path": shared.rel_path,
                    "shared_with": [{ "username": "alice", "access": "read" }]
                }))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );

        // B-16 : PATCH /api/node/share rejette un username inconnu (400) et TreeNode.access == Read
        assert_eq!(
            client
                .patch(format!("{base}/api/node/share"))
                .bearer_auth(&_admin.token)
                .json(&serde_json::json!({
                    "path": shared.rel_path,
                    "shared_with": [{ "username": "inexistant", "access": "read" }]
                }))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::BAD_REQUEST
        );
        let alice_tree: Vec<TreeNode> = client
            .get(format!("{base}/api/tree"))
            .bearer_auth(&alice.token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let welcome_node = alice_tree
            .iter()
            .find(|n| n.rel_path == "bienvenue")
            .unwrap();
        assert_eq!(welcome_node.access, Some(ShareAccess::Read));

        // B-26 : la page partagée doit remonter malgré 205 pages privées
        let hits: Vec<SearchHit> = client
            .get(format!("{base}/api/search?q=motclef&limit=25"))
            .bearer_auth(&alice.token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(hits.iter().any(|h| h.rel_path == shared.rel_path));

        // B-23 : suppression conjointe de users.json ET auth_enabled -> toujours 503
        std::fs::remove_file(tmp.path().join(".tabliau").join("users.json")).unwrap();
        std::fs::remove_file(tmp.path().join(".tabliau").join("auth_enabled")).unwrap();
        assert_eq!(
            client.get(format!("{base}/api/me")).send().await.unwrap().status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
    }

    #[tokio::test]
    async fn admin_gc_and_streaming_sync_upload() {
        let (base, _tmp, vault) = spawn_test_server(Some("admin-tok")).await;
        let client = reqwest::Client::new();

        let user: CreatedUser = client
            .post(format!("{base}/api/admin/users"))
            .bearer_auth("admin-tok")
            .json(&serde_json::json!({
                "username": "bob",
                "display_name": "Bob",
                "role": "user"
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();

        vault
            .store_page_asset("bienvenue/premiere-toile", b"orphan-asset", "png", None)
            .unwrap();

        // Non-admin refusé (403)
        assert_eq!(
            client
                .post(format!("{base}/api/admin/gc"))
                .bearer_auth(&user.token)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );

        // Admin nettoie l'asset orphelin (200)
        let gc_res: serde_json::Value = client
            .post(format!("{base}/api/admin/gc?min_age_secs=0"))
            .bearer_auth("admin-tok")
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(gc_res["removed"], 1);

        // Streaming PUT /api/sync/file + indexation FTS5
        let put_sync = client
            .put(format!(
                "{base}/api/sync/file?path=bienvenue/premiere-toile/index.md"
            ))
            .bearer_auth("admin-tok")
            .body("# Première toile\n\n<!-- tabliau:block id=\"b1\" -->\nMotUniqueSync\n")
            .send()
            .await
            .unwrap();
        assert_eq!(put_sync.status(), StatusCode::NO_CONTENT);

        // A-02 : ETag + 304 Not Modified sur /api/tree + invalidation après création de page
        let tree1 = client
            .get(format!("{base}/api/tree"))
            .bearer_auth("admin-tok")
            .send()
            .await
            .unwrap();
        assert_eq!(tree1.status(), StatusCode::OK);
        let tree_etag = tree1
            .headers()
            .get(header::ETAG)
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();

        let tree_304 = client
            .get(format!("{base}/api/tree"))
            .bearer_auth("admin-tok")
            .header(header::IF_NONE_MATCH, &tree_etag)
            .send()
            .await
            .unwrap();
        assert_eq!(tree_304.status(), StatusCode::NOT_MODIFIED);

        assert_eq!(
            client
                .post(format!("{base}/api/pages"))
                .bearer_auth("admin-tok")
                .json(&serde_json::json!({ "parent_rel": "bienvenue", "title": "Nouvelle" }))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        let tree2 = client
            .get(format!("{base}/api/tree"))
            .bearer_auth("admin-tok")
            .header(header::IF_NONE_MATCH, &tree_etag)
            .send()
            .await
            .unwrap();
        assert_eq!(tree2.status(), StatusCode::OK);
        assert_ne!(
            tree2.headers().get(header::ETAG).unwrap().to_str().unwrap(),
            tree_etag
        );
    }

    #[tokio::test]
    async fn pass3_security_fixes_are_enforced() {
        let (base, dir, vault) = spawn_test_server(Some("admin-tok")).await;
        let client = reqwest::Client::new();

        // Créer un utilisateur 'boss'
        let boss: CreatedUser = client
            .post(format!("{base}/api/admin/users"))
            .bearer_auth("admin-tok")
            .json(&serde_json::json!({
                "username": "boss",
                "display_name": "Boss",
                "role": "admin",
                "password": "correct-horse-battery"
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(boss.user.username, "boss");
        assert!(vault.read_vault_meta().unwrap().auth_initialized);

        // B-34 : 30 échecs sur d'autres comptes ne bloquent pas une connexion valide
        for i in 0..30 {
            let resp = client
                .post(format!("{base}/api/login"))
                .json(&serde_json::json!({
                    "username": format!("u{i}"),
                    "password": "wrong-password"
                }))
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
        }
        let ok_login = client
            .post(format!("{base}/api/login"))
            .json(&serde_json::json!({
                "username": "boss",
                "password": "correct-horse-battery"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(ok_login.status(), StatusCode::OK);
        let login_json: serde_json::Value = ok_login.json().await.unwrap();
        let boss_session = login_json["token"].as_str().unwrap().to_string();

        // B-39 : POST /api/logout accepte le cookie tabliau_session et révoque la session
        let logout_resp = client
            .post(format!("{base}/api/logout"))
            .header(header::COOKIE, format!("tabliau_session={boss_session}"))
            .send()
            .await
            .unwrap();
        assert_eq!(logout_resp.status(), StatusCode::NO_CONTENT);
        let after_logout = client
            .get(format!("{base}/api/me"))
            .bearer_auth(&boss_session)
            .send()
            .await
            .unwrap();
        assert_eq!(after_logout.status(), StatusCode::UNAUTHORIZED);

        // B-36 : POST /api/assets rejette les magic bytes incompatibles (ex. SVG déguisé en .png)
        let bad_upload = client
            .post(format!("{base}/api/assets?path=bienvenue/premiere-toile&ext=png"))
            .bearer_auth("admin-tok")
            .body(b"<svg onload=alert(1)>".to_vec())
            .send()
            .await
            .unwrap();
        assert_eq!(bad_upload.status(), StatusCode::BAD_REQUEST);

        // B-38 : GC respecte le délai de grâce par défaut (3600s) et accepte ?min_age_secs=0
        vault
            .store_page_asset("bienvenue/premiere-toile", b"orphan-fresh", "bin", None)
            .unwrap();
        let gc_default: serde_json::Value = client
            .post(format!("{base}/api/admin/gc"))
            .bearer_auth("admin-tok")
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(gc_default["removed"], 0);
        let gc_zero: serde_json::Value = client
            .post(format!("{base}/api/admin/gc?min_age_secs=0"))
            .bearer_auth("admin-tok")
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(gc_zero["removed"], 1);

        // B-41 : PATCH /api/node/rename retourne le titre assaini
        let rename_res: serde_json::Value = client
            .patch(format!("{base}/api/node/rename"))
            .bearer_auth("admin-tok")
            .json(&serde_json::json!({
                "path": "bienvenue/premiere-toile",
                "title": "  Titre\nAssaini  "
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(rename_res["title"], "Titre Assaini");

        // B-33 : Même après suppression de users.json + auth_enabled et redémarrage sans TABLIAU_TOKEN
        // sur un coffre sans ACL, le serveur échoue fermé (503) grâce à vault.toml:auth_initialized
        let _ = std::fs::remove_file(dir.path().join(".tabliau").join("users.json"));
        let _ = std::fs::remove_file(dir.path().join(".tabliau").join("auth_enabled"));
        let vault2 = Vault::open_or_init(dir.path()).unwrap();
        let index2 = SearchIndex::open(&vault2.index_db_path()).unwrap();
        let initial_auth_active = is_auth_initialized(&vault2)
            || matches!(load_users_checked(&vault2), UsersLoadState::Loaded(u) if !u.is_empty())
            || vault2.has_acl_metadata();
        let state2 = AppState {
            vault: vault2,
            index: Arc::new(Mutex::new(index2)),
            token: None,
            users_cache: Arc::new(RwLock::new(UsersCache::empty())),
            tree_cache: Arc::new(RwLock::new(None)),
            was_auth_active: Arc::new(AtomicBool::new(initial_auth_active)),
            login_semaphore: Arc::new(tokio::sync::Semaphore::new(4)),
            enrich_semaphore: Arc::new(tokio::sync::Semaphore::new(4)),
            sync_upload_semaphore: Arc::new(tokio::sync::Semaphore::new(4)),
            login_attempts: Arc::new(Mutex::new(HashMap::new())),
        };
        let listener2 = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr2 = listener2.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(
                listener2,
                build_router(state2).into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await;
        });
        let locked_resp = client
            .get(format!("http://{addr2}/api/tree"))
            .send()
            .await
            .unwrap();
        assert_eq!(locked_resp.status(), StatusCode::SERVICE_UNAVAILABLE);

        // B-33 résiduel : Même si tout le dossier .tabliau/ est supprimé sur un coffre peuplé,
        // open_or_init détecte le contenu existant et force auth_initialized = true (503)
        let _ = std::fs::remove_dir_all(dir.path().join(".tabliau"));
        let vault3 = Vault::open_or_init(dir.path()).unwrap();
        assert!(vault3.read_vault_meta().unwrap().auth_initialized);
        let index3 = SearchIndex::open(&vault3.index_db_path()).unwrap();
        let state3 = AppState {
            vault: vault3,
            index: Arc::new(Mutex::new(index3)),
            token: None,
            users_cache: Arc::new(RwLock::new(UsersCache::empty())),
            tree_cache: Arc::new(RwLock::new(None)),
            was_auth_active: Arc::new(AtomicBool::new(is_auth_initialized(
                &Vault::open_or_init(dir.path()).unwrap(),
            ))),
            login_semaphore: Arc::new(tokio::sync::Semaphore::new(4)),
            enrich_semaphore: Arc::new(tokio::sync::Semaphore::new(4)),
            sync_upload_semaphore: Arc::new(tokio::sync::Semaphore::new(4)),
            login_attempts: Arc::new(Mutex::new(HashMap::new())),
        };
        let listener3 = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr3 = listener3.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(
                listener3,
                build_router(state3).into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await;
        });
        let locked_no_dot_tabliau = client
            .get(format!("http://{addr3}/api/tree"))
            .send()
            .await
            .unwrap();
        assert_eq!(locked_no_dot_tabliau.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn sync_pairs_starter_vaults_and_search_paginates_past_private_hits() {
        // B-35 / B-47 : starter local -> serveur avec starter modifié ne doit pas écraser le serveur
        let (base, _remote_dir, remote_vault) = spawn_test_server(Some("admin-tok")).await;
        let mut srv_doc = remote_vault.load_page("bienvenue/premiere-toile").unwrap();
        let first_block_id = srv_doc.canvas.blocks.keys().next().unwrap().clone();
        srv_doc
            .markdown_blocks
            .insert(first_block_id, "ContenuServeurModifie".to_string());
        remote_vault
            .save_page("bienvenue/premiere-toile", &mut srv_doc)
            .unwrap();

        let local_dir = tempdir().unwrap();
        let local_vault = Vault::open_or_init(local_dir.path()).unwrap();
        let mut local_idx = SearchIndex::open(&local_vault.index_db_path()).unwrap();
        local_vault.ensure_starter_content(&mut local_idx).unwrap();
        local_idx.rebuild(&local_vault).unwrap();

        let remote_id = remote_vault.read_vault_meta().unwrap().id;
        assert_ne!(local_vault.read_vault_meta().unwrap().id, remote_id);
        let report = sync_with_remote(&local_vault, &base, Some("admin-tok"))
            .await
            .unwrap();
        assert_eq!(local_vault.read_vault_meta().unwrap().id, remote_id);
        assert_eq!(report.uploaded, 0);
        assert!(report.downloaded >= 1);
        let srv_after = remote_vault.load_page("bienvenue/premiere-toile").unwrap();
        assert!(srv_after
            .markdown_blocks
            .values()
            .any(|v| v.contains("ContenuServeurModifie")));

        // B-47 : coffre local existant (contenu utilisateur) -> serveur neuf (starter seul) s'appaire et pousse
        let (fresh_base, _fresh_dir, fresh_vault) = spawn_test_server(Some("admin-tok")).await;
        let existing_dir = tempdir().unwrap();
        let existing_vault = Vault::open_or_init(existing_dir.path()).unwrap();
        let nb = existing_vault.create_container(None, "MesNotes").unwrap();
        existing_vault.create_page(&nb.rel_path, "Locale").unwrap();
        let existing_report = sync_with_remote(&existing_vault, &fresh_base, Some("admin-tok"))
            .await
            .unwrap();
        assert_eq!(
            existing_vault.read_vault_meta().unwrap().id,
            fresh_vault.read_vault_meta().unwrap().id
        );
        assert!(existing_report.uploaded > 0);

        // B-37 : la recherche non-admin pagine au-delà d'un lot de 500 hits privés
        let client = reqwest::Client::new();
        let alice: CreatedUser = client
            .post(format!("{base}/api/admin/users"))
            .bearer_auth("admin-tok")
            .json(&serde_json::json!({
                "username": "alice",
                "display_name": "Alice",
                "role": "user"
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();

        // Créer 510 pages privées contenant "MotPagination" et 1 page partagée avec Alice
        for i in 0..510 {
            let created = client
                .post(format!("{base}/api/pages"))
                .bearer_auth("admin-tok")
                .json(&serde_json::json!({
                    "parent_rel": "bienvenue",
                    "title": format!("Priv {i:03}")
                }))
                .send()
                .await
                .unwrap()
                .json::<CreatedPage>()
                .await
                .unwrap();
            let mut doc = created.doc;
            doc.markdown_blocks
                .insert("b1".to_string(), "MotPagination prive".to_string());
            client
                .put(format!("{base}/api/page?path={}", created.rel_path))
                .bearer_auth("admin-tok")
                .json(&doc)
                .send()
                .await
                .unwrap();
        }

        let shared = client
            .post(format!("{base}/api/pages"))
            .bearer_auth("admin-tok")
            .json(&serde_json::json!({
                "parent_rel": "bienvenue",
                "title": "Partagee Pagination"
            }))
            .send()
            .await
            .unwrap()
            .json::<CreatedPage>()
            .await
            .unwrap();
        let mut sdoc = shared.doc;
        sdoc.markdown_blocks
            .insert("b1".to_string(), "MotPagination partage".to_string());
        client
            .put(format!("{base}/api/page?path={}", shared.rel_path))
            .bearer_auth("admin-tok")
            .json(&sdoc)
            .send()
            .await
            .unwrap();
        client
            .patch(format!("{base}/api/node/share"))
            .bearer_auth("admin-tok")
            .json(&serde_json::json!({
                "path": shared.rel_path,
                "shared_with": [{ "username": "alice", "access": "read" }]
            }))
            .send()
            .await
            .unwrap();

        let hits: Vec<SearchHit> = client
            .get(format!("{base}/api/search?q=MotPagination&limit=10"))
            .bearer_auth(&alice.token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].rel_path, shared.rel_path);
    }
}
