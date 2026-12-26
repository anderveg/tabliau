use std::fs;
use std::path::PathBuf;

use argon2::password_hash::rand_core::OsRng;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{Result, TabliauError};
use crate::fs_atomic::write_atomic;
use crate::model::new_ulid;
use crate::vault::Vault;

const MAX_SESSIONS_PER_USER: usize = 10;
const SESSION_TTL_DAYS: i64 = 30;
const DUMMY_ARGON2_HASH: &str =
    "$argon2id$v=19$m=19456,t=2,p=1$AAAAAAAAAAAAAAAAAAAAAA$AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

/// Rôle d'un utilisateur sur un serveur Tabliau auto-hébergé.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UserRole {
    Admin,
    User,
}

/// Entrée de session stockée dans `UserRecord` (rétrocompatible avec l'ancien format chaîne).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum SessionEntry {
    Timed {
        hash: String,
        created_at: DateTime<Utc>,
    },
    Legacy(String),
}

impl SessionEntry {
    pub fn hash(&self) -> &str {
        match self {
            SessionEntry::Timed { hash, .. } => hash,
            SessionEntry::Legacy(h) => h,
        }
    }

    pub fn is_expired(&self, now: DateTime<Utc>) -> bool {
        match self {
            SessionEntry::Timed { created_at, .. } => {
                now.signed_duration_since(*created_at) > Duration::days(SESSION_TTL_DAYS)
            }
            SessionEntry::Legacy(_) => true,
        }
    }
}

/// Enregistrement complet d'un utilisateur stocké dans `.tabliau/users.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UserRecord {
    pub id: String,
    pub username: String,
    pub display_name: String,
    pub role: UserRole,
    pub token_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub session_token_hashes: Vec<SessionEntry>,
    pub created_at: DateTime<Utc>,
}

impl UserRecord {
    /// Retourne les empreintes des sessions actives (non expirées).
    pub fn active_session_hashes(&self) -> Vec<&str> {
        let now = Utc::now();
        self.session_token_hashes
            .iter()
            .filter(|e| !e.is_expired(now))
            .map(SessionEntry::hash)
            .collect()
    }
}

/// Vue publique d'un utilisateur (sans empreinte de jeton ni mot de passe).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UserPublic {
    pub id: String,
    pub username: String,
    pub display_name: String,
    pub role: UserRole,
    #[serde(default)]
    pub has_password: bool,
    pub created_at: DateTime<Utc>,
}

impl From<&UserRecord> for UserPublic {
    fn from(u: &UserRecord) -> Self {
        Self {
            id: u.id.clone(),
            username: u.username.clone(),
            display_name: u.display_name.clone(),
            role: u.role,
            has_password: u.password_hash.is_some(),
            created_at: u.created_at,
        }
    }
}

/// Réponse renvoyée lors de la création d'un utilisateur (jeton en clair affiché une seule fois).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CreatedUser {
    pub user: UserPublic,
    pub token: String,
}

fn users_path(vault: &Vault) -> PathBuf {
    vault.root().join(".tabliau").join("users.json")
}

fn auth_marker_path(vault: &Vault) -> PathBuf {
    vault.root().join(".tabliau").join("auth_enabled")
}

/// Indique si l'authentification multi-utilisateurs a déjà été initialisée sur ce coffre.
pub fn is_auth_initialized(vault: &Vault) -> bool {
    auth_marker_path(vault).exists() || vault.read_vault_meta().is_ok_and(|m| m.auth_initialized)
}

/// Migre un coffre pré-existant ayant déjà des utilisateurs en créant `.tabliau/auth_enabled` et en persistant `auth_initialized`.
pub fn ensure_auth_marker_if_users_exist(vault: &Vault) {
    if !is_auth_initialized(vault) {
        if let UsersLoadState::Loaded(users) = load_users_checked(vault) {
            if !users.is_empty() {
                let _ = write_atomic(&auth_marker_path(vault), b"1");
                let _ = vault.mark_auth_initialized();
            }
        }
    } else if !vault.read_vault_meta().is_ok_and(|m| m.auth_initialized) {
        let _ = vault.mark_auth_initialized();
    }
}

/// Calcule le SHA-256 hexadécimal d'un jeton d'accès.
pub fn hash_token(token: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(token.as_bytes());
    let digest = hasher.finalize();
    crate::fs_atomic::encode_hex(&digest)
}

/// Hache un mot de passe avec Argon2id (longueur 6..=128 caractères).
pub fn hash_password(password: &str) -> Result<String> {
    let len = password.chars().count();
    if !(6..=128).contains(&len) {
        return Err(TabliauError::InvalidFormat(
            "le mot de passe doit contenir entre 6 et 128 caractères".to_string(),
        ));
    }
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| TabliauError::InvalidFormat(format!("hachage mot de passe impossible : {e}")))
}

/// Vérifie un mot de passe par rapport à son empreinte Argon2id PHC.
pub fn verify_password(password: &str, phc_hash: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(phc_hash) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

fn constant_time_eq_bytes(a: &[u8], b: &[u8]) -> bool {
    let max_len = a.len().max(b.len());
    let mut diff = a.len() ^ b.len();
    for i in 0..max_len {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        diff |= usize::from(x ^ y);
    }
    diff == 0
}

/// Vérifie en temps constant si un `UserRecord` correspond à l'empreinte d'un jeton Bearer valide.
pub fn user_matches_token_hash(user: &UserRecord, candidate_hash: &str) -> bool {
    let cand = candidate_hash.as_bytes();
    let now = Utc::now();
    let mut ok = constant_time_eq_bytes(user.token_hash.as_bytes(), cand);
    for entry in &user.session_token_hashes {
        if !entry.is_expired(now) && constant_time_eq_bytes(entry.hash().as_bytes(), cand) {
            ok = true;
        }
    }
    ok
}

/// État de chargement de `.tabliau/users.json` (fail-closed en cas de corruption).
#[derive(Debug, Clone)]
pub enum UsersLoadState {
    Absent,
    Loaded(Vec<UserRecord>),
    Corrupted(String),
}

/// Charge `.tabliau/users.json` en distinguant absence, succès et corruption.
pub fn load_users_checked(vault: &Vault) -> UsersLoadState {
    let path = users_path(vault);
    match fs::read_to_string(&path) {
        Ok(raw) => match serde_json::from_str::<Vec<UserRecord>>(&raw) {
            Ok(users) => UsersLoadState::Loaded(users),
            Err(e) => UsersLoadState::Corrupted(format!("JSON invalide : {e}")),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => UsersLoadState::Absent,
        Err(e) => UsersLoadState::Corrupted(format!("lecture impossible : {e}")),
    }
}

/// Charge la liste des utilisateurs depuis `.tabliau/users.json`.
pub fn load_users(vault: &Vault) -> Vec<UserRecord> {
    match load_users_checked(vault) {
        UsersLoadState::Loaded(users) => users,
        UsersLoadState::Absent | UsersLoadState::Corrupted(_) => Vec::new(),
    }
}

/// Sauvegarde atomiquement la liste des utilisateurs dans `.tabliau/users.json`.
pub fn save_users(vault: &Vault, users: &[UserRecord]) -> Result<()> {
    let path = users_path(vault);
    let json = serde_json::to_string_pretty(users)?;
    write_atomic(&path, json.as_bytes())?;
    if !users.is_empty() {
        if !auth_marker_path(vault).exists() {
            write_atomic(&auth_marker_path(vault), b"1")?;
        }
        vault.mark_auth_initialized()?;
    }
    Ok(())
}

fn load_users_for_mutation(vault: &Vault) -> Result<Vec<UserRecord>> {
    match load_users_checked(vault) {
        UsersLoadState::Loaded(u) => Ok(u),
        UsersLoadState::Absent => Ok(Vec::new()),
        UsersLoadState::Corrupted(e) => Err(TabliauError::InvalidFormat(format!(
            "fichier utilisateurs corrompu : {e}"
        ))),
    }
}

/// Crée un utilisateur, génère un jeton d'accès unique et hache un mot de passe optionnel.
pub fn create_user(
    vault: &Vault,
    username: &str,
    display_name: &str,
    role: UserRole,
    password: Option<&str>,
) -> Result<CreatedUser> {
    let uname = username.trim().to_ascii_lowercase();
    if uname.len() < 2
        || uname.len() > 32
        || !uname
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(TabliauError::InvalidFormat(
            "nom d'utilisateur invalide (2-32 caractères alphanumériques, '-' ou '_')".to_string(),
        ));
    }

    let mut users = load_users_for_mutation(vault)?;
    if users.iter().any(|u| u.username == uname) || uname == "admin" || uname == "__admin__" {
        return Err(TabliauError::InvalidFormat(format!(
            "l'utilisateur '{uname}' existe déjà"
        )));
    }

    let password_hash = match password {
        Some(p) if !p.is_empty() => Some(hash_password(p)?),
        _ => None,
    };

    let dname = display_name.trim();
    let final_display = if dname.is_empty() {
        uname.clone()
    } else {
        dname.chars().take(64).collect()
    };

    let token = format!("tbl_{}{}", new_ulid(), new_ulid());
    let record = UserRecord {
        id: new_ulid(),
        username: uname,
        display_name: final_display,
        role,
        token_hash: hash_token(&token),
        password_hash,
        session_token_hashes: Vec::new(),
        created_at: Utc::now(),
    };
    let pub_view = UserPublic::from(&record);
    users.push(record);
    save_users(vault, &users)?;

    Ok(CreatedUser {
        user: pub_view,
        token,
    })
}

/// Définit ou met à jour le mot de passe d'un utilisateur, révoque ses sessions et régénère son jeton statique.
pub fn set_user_password(vault: &Vault, user_id: &str, new_password: &str) -> Result<()> {
    let new_hash = hash_password(new_password)?;
    let mut users = match load_users_checked(vault) {
        UsersLoadState::Loaded(u) => u,
        UsersLoadState::Absent => {
            return Err(TabliauError::NotFound("utilisateur introuvable".to_string()))
        }
        UsersLoadState::Corrupted(e) => {
            return Err(TabliauError::InvalidFormat(format!(
                "fichier utilisateurs corrompu : {e}"
            )))
        }
    };
    let Some(user) = users.iter_mut().find(|u| u.id == user_id) else {
        return Err(TabliauError::NotFound("utilisateur introuvable".to_string()));
    };
    user.password_hash = Some(new_hash);
    user.session_token_hashes.clear();
    let rotated = format!("tbl_{}{}", new_ulid(), new_ulid());
    user.token_hash = hash_token(&rotated);
    save_users(vault, &users)
}

/// Authentifie un couple identifiant / mot de passe et ouvre un jeton de session.
pub fn authenticate_user_password(
    vault: &Vault,
    username: &str,
    password: &str,
) -> Result<Option<(UserRecord, String)>> {
    let uname = username.trim().to_ascii_lowercase();
    let mut users = match load_users_checked(vault) {
        UsersLoadState::Loaded(u) => u,
        UsersLoadState::Absent => {
            let _ = verify_password(password, DUMMY_ARGON2_HASH);
            return Ok(None);
        }
        UsersLoadState::Corrupted(e) => {
            return Err(TabliauError::InvalidFormat(format!(
                "configuration utilisateurs corrompue : {e}"
            )))
        }
    };
    let Some(pos) = users.iter().position(|u| u.username == uname) else {
        let _ = verify_password(password, DUMMY_ARGON2_HASH);
        return Ok(None);
    };
    let Some(phc) = users[pos].password_hash.as_deref() else {
        let _ = verify_password(password, DUMMY_ARGON2_HASH);
        return Ok(None);
    };
    if !verify_password(password, phc) {
        return Ok(None);
    }

    let now = Utc::now();
    let session_token = format!("tbl_{}{}", new_ulid(), new_ulid());
    let session_hash = hash_token(&session_token);
    let sessions = &mut users[pos].session_token_hashes;
    sessions.retain(|s| !s.is_expired(now));
    sessions.push(SessionEntry::Timed {
        hash: session_hash,
        created_at: now,
    });
    if sessions.len() > MAX_SESSIONS_PER_USER {
        let excess = sessions.len() - MAX_SESSIONS_PER_USER;
        sessions.drain(0..excess);
    }
    let updated_user = users[pos].clone();
    save_users(vault, &users)?;
    Ok(Some((updated_user, session_token)))
}

/// Révoque un jeton de session ouvert par mot de passe.
pub fn revoke_session_token(vault: &Vault, token: &str) -> Result<bool> {
    let candidate = hash_token(token.trim());
    let mut users = match load_users_checked(vault) {
        UsersLoadState::Loaded(u) => u,
        UsersLoadState::Absent => return Ok(false),
        UsersLoadState::Corrupted(e) => {
            return Err(TabliauError::InvalidFormat(format!(
                "configuration utilisateurs corrompue : {e}"
            )))
        }
    };
    let mut changed = false;
    for user in &mut users {
        let before = user.session_token_hashes.len();
        user.session_token_hashes
            .retain(|s| !constant_time_eq_bytes(s.hash().as_bytes(), candidate.as_bytes()));
        if user.session_token_hashes.len() != before {
            changed = true;
        }
    }
    if changed {
        save_users(vault, &users)?;
    }
    Ok(changed)
}

/// Supprime un utilisateur, purge ses références ACL et protège le dernier admin.
pub fn delete_user_checked(vault: &Vault, user_id: &str, has_global_token: bool) -> Result<()> {
    let mut users = match load_users_checked(vault) {
        UsersLoadState::Loaded(u) => u,
        UsersLoadState::Absent => {
            return Err(TabliauError::NotFound("utilisateur introuvable".to_string()))
        }
        UsersLoadState::Corrupted(e) => {
            return Err(TabliauError::InvalidFormat(format!(
                "fichier utilisateurs corrompu : {e}"
            )))
        }
    };
    let Some(pos) = users.iter().position(|u| u.id == user_id) else {
        return Err(TabliauError::NotFound("utilisateur introuvable".to_string()));
    };
    let target_role = users[pos].role;
    if !has_global_token {
        if users.len() <= 1 {
            return Err(TabliauError::InvalidFormat(
                "impossible de supprimer le dernier utilisateur sans TABLIAU_TOKEN".to_string(),
            ));
        }
        if target_role == UserRole::Admin
            && users.iter().filter(|u| u.role == UserRole::Admin).count() <= 1
        {
            return Err(TabliauError::InvalidFormat(
                "impossible de supprimer le dernier administrateur".to_string(),
            ));
        }
    }
    let deleted_username = users[pos].username.clone();
    users.remove(pos);
    save_users(vault, &users)?;
    vault.purge_user_references(&deleted_username)?;
    Ok(())
}

/// Supprime un utilisateur par son identifiant.
pub fn delete_user(vault: &Vault, user_id: &str) -> Result<()> {
    delete_user_checked(vault, user_id, true)
}

/// Authentifie un jeton Bearer auprès de `.tabliau/users.json` en temps constant.
pub fn authenticate_user_token(vault: &Vault, token: &str) -> Option<UserRecord> {
    let candidate = hash_token(token.trim());
    let users = load_users(vault);
    let mut matched: Option<UserRecord> = None;
    for user in users {
        if user_matches_token_hash(&user, &candidate) {
            matched = Some(user);
        }
    }
    matched
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ShareAccess, ShareEntry};
    use tempfile::tempdir;

    #[test]
    fn dummy_argon2_hash_is_valid_phc() {
        assert!(PasswordHash::new(DUMMY_ARGON2_HASH).is_ok());
        assert!(!verify_password("anything", DUMMY_ARGON2_HASH));
    }

    #[test]
    fn user_crud_and_token_auth() {
        let tmp = tempdir().unwrap();
        let vault = Vault::open_or_init(tmp.path()).unwrap();
        assert!(!is_auth_initialized(&vault));

        let created = create_user(&vault, "Alice", "Alice Martin", UserRole::User, None).unwrap();
        assert!(is_auth_initialized(&vault));
        assert_eq!(created.user.username, "alice");
        assert!(!created.user.has_password);
        assert!(created.token.starts_with("tbl_"));

        assert!(create_user(&vault, "alice", "Dup", UserRole::User, None).is_err());
        assert!(create_user(&vault, "a", "Too short", UserRole::User, None).is_err());

        let authed = authenticate_user_token(&vault, &created.token).unwrap();
        assert_eq!(authed.username, "alice");
        assert!(authenticate_user_token(&vault, "wrong-token").is_none());

        delete_user(&vault, &created.user.id).unwrap();
        assert!(load_users(&vault).is_empty());
        assert!(is_auth_initialized(&vault));
    }

    #[test]
    fn password_login_multi_sessions_reset_revokes_and_ttl() {
        let tmp = tempdir().unwrap();
        let vault = Vault::open_or_init(tmp.path()).unwrap();

        assert!(create_user(&vault, "bob", "Bob", UserRole::User, Some("123")).is_err());
        let created =
            create_user(&vault, "bob", "Bob", UserRole::User, Some("secret-123")).unwrap();
        assert!(created.user.has_password);

        assert!(authenticate_user_password(&vault, "bob", "wrong")
            .unwrap()
            .is_none());
        assert!(authenticate_user_password(&vault, "unknown", "secret-123")
            .unwrap()
            .is_none());

        let (u1, tok1) = authenticate_user_password(&vault, "BOB", "secret-123")
            .unwrap()
            .expect("login ok");
        assert_eq!(u1.username, "bob");
        assert!(authenticate_user_token(&vault, &tok1).is_some());

        // Limite FIFO à 10 sessions
        for _ in 0..11 {
            let _ = authenticate_user_password(&vault, "bob", "secret-123")
                .unwrap()
                .unwrap();
        }
        assert!(authenticate_user_token(&vault, &tok1).is_none());
        let latest_users = load_users(&vault);
        assert_eq!(latest_users[0].session_token_hashes.len(), MAX_SESSIONS_PER_USER);

        // Mise à jour mot de passe révoque toutes les sessions en cours ET le jeton statique (B-24)
        let (_, tok_before_reset) = authenticate_user_password(&vault, "bob", "secret-123")
            .unwrap()
            .unwrap();
        assert!(authenticate_user_token(&vault, &tok_before_reset).is_some());
        assert!(authenticate_user_token(&vault, &created.token).is_some());
        set_user_password(&vault, &created.user.id, "new-secret-456").unwrap();
        assert!(authenticate_user_token(&vault, &tok_before_reset).is_none());
        assert!(authenticate_user_token(&vault, &created.token).is_none());
        assert!(authenticate_user_password(&vault, "bob", "secret-123")
            .unwrap()
            .is_none());

        let (_, tok2) = authenticate_user_password(&vault, "bob", "new-secret-456")
            .unwrap()
            .unwrap();
        assert!(authenticate_user_token(&vault, &tok2).is_some());
        assert!(revoke_session_token(&vault, &tok2).unwrap());
        assert!(authenticate_user_token(&vault, &tok2).is_none());
    }

    #[test]
    fn delete_user_purges_acl_references() {
        let tmp = tempdir().unwrap();
        let vault = Vault::open_or_init(tmp.path()).unwrap();
        vault.create_container(None, "Travail").unwrap();
        vault.create_page("travail", "Plan").unwrap();
        vault.set_node_owner("travail/plan", "bob").unwrap();
        vault
            .set_node_sharing(
                "travail",
                vec![
                    ShareEntry {
                        username: "bob".to_string(),
                        access: ShareAccess::Write,
                    },
                    ShareEntry {
                        username: "alice".to_string(),
                        access: ShareAccess::Read,
                    },
                ],
            )
            .unwrap();

        let bob = create_user(&vault, "bob", "Bob", UserRole::User, None).unwrap();
        delete_user(&vault, &bob.user.id).unwrap();

        assert!(!vault.is_node_owner("travail/plan", "bob"));
        let meta = vault.load_node_meta("travail").unwrap().unwrap();
        assert_eq!(meta.shared_with.len(), 1);
        assert_eq!(meta.shared_with[0].username, "alice");
    }

    #[test]
    fn load_users_checked_detects_corruption_and_protects_last_admin() {
        let tmp = tempdir().unwrap();
        let vault = Vault::open_or_init(tmp.path()).unwrap();
        assert!(matches!(load_users_checked(&vault), UsersLoadState::Absent));

        let admin = create_user(&vault, "boss", "Boss", UserRole::Admin, None).unwrap();
        assert!(delete_user_checked(&vault, &admin.user.id, false).is_err());

        fs::write(users_path(&vault), "not valid json [").unwrap();
        assert!(matches!(
            load_users_checked(&vault),
            UsersLoadState::Corrupted(_)
        ));
    }

    #[test]
    fn legacy_session_entries_are_rejected_as_expired() {
        let tmp = tempdir().unwrap();
        let vault = Vault::open_or_init(tmp.path()).unwrap();
        let bob = create_user(&vault, "bob", "Bob", UserRole::User, None).unwrap();

        let legacy_tok = "tbl_legacy_token_test";
        let legacy_hash = hash_token(legacy_tok);
        let mut users = load_users(&vault);
        users[0]
            .session_token_hashes
            .push(SessionEntry::Legacy(legacy_hash.clone()));
        let raw = serde_json::to_string_pretty(&users).unwrap();
        fs::write(users_path(&vault), raw).unwrap();

        let reloaded = load_users(&vault);
        assert!(!user_matches_token_hash(&reloaded[0], &legacy_hash));
        assert!(user_matches_token_hash(&reloaded[0], &hash_token(&bob.token)));
    }
}
