# Journal des modifications

Format inspiré de [Keep a Changelog](https://keepachangelog.com/fr/1.1.0/).

## [0.1.2.0] - 2026-12-26

### Ajouté
- **Export & import local des carnets (`tabliau-core`, `tabliau-server`, `src-tauri`, `apps/web`)** :
  - Export d'un ou plusieurs carnets en archive `.zip` (Desktop, Android et Web avec streaming `res.body.pipeTo` via `showSaveFilePicker`) ou en dossier local (Desktop), avec filtrage par droits effectifs de lecture (`POST /api/export`) et neutralisation des ACL (`owner`, `shared_with`, `sync`).
  - Import de sauvegardes locales (`.zip` ou dossier local sur Desktop ; `.zip` sans Base64 sur Android avec repli si nécessaire) avec protection anti Zip-Slip / zip-bomb, création atomique du dossier racine et renommage automatique `-import` en cas de collision.
- **CI & benchmarks (`criterion`)** :
  - Pipeline GitHub Actions (`.github/workflows/ci.yml`) exécutant tests frontend, `svelte-check`, build avec budget de bundle (60 Kio gzip), tests Rust, `clippy` et compilation des benchmarks `criterion` (`tabliau-core/benches/core_bench.rs`).

### Corrigé & Sécurisé
- **Authentification, sessions & contrôle d'accès (`tabliau-core`, `tabliau-server`, `src-tauri`)** :
  - Expiration des sessions `Legacy`, clé typée `TreeViewKey` (interdiction du nom d'utilisateur `__admin__`), cookie de session réservé aux jetons de session, `/api/logout` exempt du middleware d'authentification et révoquant à la fois le jeton Bearer et le cookie `tabliau_session`.
  - `GET /api/users` restreint au propriétaire du nœud (`?path=`) ou à l'administrateur, `TABLIAU_TRUSTED_PROXIES` (IP/CIDR) et quota par utilisateur sur `/api/login` et `/api/enrich`, journaux d'audit serveur sur les actions sensibles.
  - Refus d'écrasement d'un `_node.toml` corrompu sans fuite du chemin absolu du coffre (avec déduplication des logs stderr), rafraîchissement de `page_readers` lors des synchronisations, `PUT /api/page` limité aux pages existantes (plafond 16 Mio), et détection de conflits `ETag` / `If-Match` (`409 Conflict`).
  - Validation *magic bytes* et décodage base64 strict côté Tauri (`store_page_asset`).
- **Durabilité & ergonomie (`vault.rs`, `apps/web`)** :
  - Sauvegarde durable (`fsync`) toutes les 10 minutes par page et à la fermeture/masquage (`pagehide`, `visibilitychange`, `Ctrl+S` via `?durable=true`).
  - Mode Focus conservant une instance Tiptap unique (`portalToBody`), accessibilité clavier étendue et piège de focus (`focusTrap`) sur toutes les modales.

### Optimisé
- Streaming `POST /api/assets` vers fichier temporaire disque avec calcul SHA-256 à la volée et contrôle *magic bytes* précoce (réduction du pic RAM).
- Lecteur SQLite WAL séparé (`SearchIndexReader`) hors du verrou d'écriture pour les recherches FTS5, empreinte SHA-256 par fichier et démarrage incrémental (`sync_if_needed`), cache `(Bytes, ETag)` sur `/api/tree` et synchro concurrente bornée (`Semaphore(4)`, timeout 600 s).
- Chargement paresseux des modales Export/Import (~57,7 Ko gzip initial), cache PWA versionné par build, recalcul incrémental des seules arêtes incidentes au déplacement et cache de défilement dans `Canvas.svelte`.

## [0.1.1.0] - 2026-12-23

### Ajouté
- **Navigation tactile & barre d'actions du bloc sélectionné (`apps/web`)** :
  - Appui long immobile (~420 ms) à l'intérieur d'un bloc zoomé pour déplacer spatialement la toile sur Android/tactile (avec retour haptique si supporté).
  - Barre flottante temporaire d'actions pour le bloc actif (`↗ Flèche`, `⤢ Agrandir` / `Ouvrir`, `↻ Actualiser`, `◎ Recentrer`, `Supprimer`, fermer) configurable dans **Réglages → Couleurs** (`En haut`, `En bas` ou `Masquée`).

### Corrigé
- **Médias sur Android (`src-tauri`, `apps/web`)** :
  - Support de `InvokeBody::Json` (`base64`) dans `store_page_asset` pour contourner la désactivation de l'IPC binaire par Tauri v2 sur Android (`+ Média` fonctionnel après sélection).
  - Résolution des URLs d'assets via `convertFileSrc('', 'tabliau-asset')` (schéma HTTPS en release Android) et ajout de `Access-Control-Allow-Origin: *` sur le protocole `tabliau-asset`.
  - Détection d'extension prioritaire via le type MIME dans `ingestMediaFile` pour les fichiers Android `content://` sans extension dans leur nom.

## [0.1.0.1] - 2026-12-23

### Corrigé
- **Synchronisation (`B-47`)** : appairage symétrique entre un coffre local existant et un serveur neuf (starter seul) ; lors de l'appairage d'un poste neuf (starter seul) vers un serveur existant, le starter local n'écrase plus le contenu serveur.
- **Récupération coffre sans `.tabliau/` (`B-48`)** : message explicite au démarrage et dans l'erreur HTTP `503` guidant vers le déblocage via `TABLIAU_TOKEN`.
- **Docker & documentation (`B-49`, `B-50`, `B-45`)** : `docker-compose.yml` lié par défaut à `127.0.0.1:3030`, documentation de `TABLIAU_COOKIE_SECURE` / `X-Forwarded-Proto`, procédure de premier démarrage / récupération et périmètre PWA dans `README.md`.
- **Déconnexion Web (`B-50`)** : `api.logout()` appelle `POST /api/logout` même en absence de jeton Bearer dans `localStorage` afin de purger le cookie `HttpOnly`.

## [0.1.0.0] - 2026-12-23

### Corrigé & Sécurisé (Suite à l'audit 2026-12-23 — passes 1, 2 et 3)
- **Authentification, sessions & ACL (`tabliau-core`, `tabliau-server`)** :
  - **B-01 / B-23 / B-33 / A-28** : marqueur `.tabliau/auth_enabled` (avec migration automatique au démarrage), persistance `auth_initialized` dans `.tabliau/vault.toml` (`VaultMeta`, activé automatiquement si un coffre pré-peuplé est ouvert sans `.tabliau/`), latch `was_auth_active` initialisé au démarrage pour échouer fermé (`503`) même en cas de suppression conjointe de `users.json` et `auth_enabled` sur un coffre mono-admin sans ACL, tout en supprimant le scan disque `has_acl_metadata()` par requête dans `auth_middleware`.
  - **B-02** : `Vault::purge_user_references` nettoie `owner` et `shared_with` dans tout le coffre lors de `delete_user_checked`.
  - **B-03 / B-24** : expiration absolue des sessions à 30 jours (`SessionEntry::Timed`), révocation de toutes les sessions actives **et** régénération du jeton statique lors d'un changement de mot de passe (`set_user_password`).
  - **B-04** : `GET /api/assets` renvoie `Cache-Control: private, no-store` et `Vary: Authorization` en mode multi-utilisateurs (même sans `TABLIAU_TOKEN`).
  - **B-07 / B-25 / B-34 / A-07** : limitation sur `POST /api/login` par `(ip, username)` (10 échecs/min) et par `ip` (60 échecs/min) avec réinitialisation du compteur IP sur connexion réussie, plafond mot de passe à 256 octets (`400`), sémaphore Argon2id (4 calculs concurrents max, timeout 5 s) et empreinte factice en temps constant (`DUMMY_ARGON2_HASH`).
  - **B-08 / B-27 / B-39** : en-têtes `X-Content-Type-Options: nosniff` sur tous les fichiers statiques, `Referrer-Policy`, `X-Frame-Options: DENY` et `Content-Security-Policy` durcie (`connect-src` restreint sans `https:` générique) ; cookie `HttpOnly` (`tabliau_session`, `SameSite=Lax`, `Path=/api/assets`, `; Secure` automatique sous HTTPS ou `TABLIAU_COOKIE_SECURE=1`), révocation de session via cookie sur `POST /api/logout`, et blocage des identifiants en `http://` vers des hôtes distants non locaux.
  - **B-11 / B-36** : redirections anti-SSRF asynchrones avec épinglage DNS (`.resolve(...)` contre le DNS rebinding), blocage des downgrades `https → http`, vérification des *magic bytes* d'images (`detect_image_magic`) et validation `validate_asset_magic` sur `POST /api/assets` (`400` si le contenu ne correspond pas à l'extension), plus sémaphore de concurrence sur `/api/enrich`.
  - **B-10 / B-35 / B-40 / B-42 / A-04 / A-29 / A-36** : téléchargement et upload client en streaming (`tokio::fs::File` + `reqwest::Body::from`), `sync_all()` avant `rename` côté client et serveur, vérification de taille et SHA-256 à l'arrivée, appairage automatique de `vault_id` y compris entre deux coffres ne contenant que le contenu starter, `build_manifest` dans `spawn_blocking`, streaming côté serveur (`put_sync_file` avec `http_body_util` + sémaphore 4 permits) et suppression du `idx.rebuild` synchrone sous verrou lorsque `_node.toml` arrive avant `index.md`.
  - **B-12 / B-43 / A-06** : `MAX_RANGE_CHUNK_BYTES` porté à 8 Mo dans `tabliau-asset` (note : `store_page_asset` conserve une copie depuis `&InvokeBody::Raw` imposée par l'API Tauri v2).
  - **B-14 / B-38 / A-12** : ajout de `Vault::gc_all_assets`, route `POST /api/admin/gc` (délai de grâce par défaut de `3600` s, surchargeable via `?min_age_secs=`), commande Tauri `gc_vault_assets(3600)`, confirmation dans `SettingsModal`, limite client à 50 Mo et avertissement si miniature PDF indisponible.
  - **B-15 / B-41** : échappement `%3C`/`%3E` dans `escape_md_target`, support des titres Markdown `[label](url "titre")`, préservation du canvas dans `reconcile_page` si `index.md` est vidé accidentellement, et retour du titre assaini (`sanitize_title`) dans `PATCH /api/node/rename`.
  - **B-16** : exposition de `TreeNode.access` (`read`/`write`) pour masquer les actions d'édition en lecture seule dans l'arborescence, et validation des utilisateurs cibles dans `PATCH /api/node/share`.
  - **B-17 / A-11** : `ResizeObserver` réactif sur les blocs dans `Canvas.svelte` (suppression des lectures DOM dans `$derived`) et suppression de l'autosave au simple clic de sélection.
  - **A-02 / A-30** : cache mémoire `tree_cache` avec invalidation ciblée (omise sur `PUT /api/page` quand le titre n'a pas changé) et support `ETag` / `304 Not Modified` sur `GET /api/tree`.
  - **Bloc 4 / B-46 (Tests, Docker & Docs)** : ajout de `apps/web/tests/frontend.test.mjs` (`npm test`), cache de couches Cargo + `HEALTHCHECK` dans `Dockerfile`, mise à jour complète de `README.md`, `roadmap.md` et `done/index.md`, et recompilation de l'APK release `aarch64`.
  - **B-13 / B-26 / B-37 / A-03 / A-08 / A-34** : `UsersCache` sans clonage profond (`Arc<UsersLoadState>`), relâchement du verrou SQLite FTS5 avant le filtrage ACL dans `/api/search`, et pagination FTS5 (`search_with_offset` par lots de 500) croisée avec un `HashSet` issu de `tree_cache` (sans plafond à 2 000 ni relecture `_node.toml` par hit).
  - **B-28 / A-23** : `Vault::save_page` ne réécrit plus `_node.toml` (et le conserve en `write_atomic` fsyncé) lorsque ni le contenu Markdown, ni `canvas.json`, ni les métadonnées n'ont changé.
- **Frontend & PWA (`apps/web`)** :
  - **B-05 / B-45** : Service Worker mis à jour (`tabliau-pwa-v5`) sans mise en cache des réponses `/api/*` et retrait du balayage redondant dans `setWebToken`.
  - **B-06 / B-09 / B-30 / B-44** : purge complète de l'état de session, des champs d'authentification et des modales (`clearSession`) sur déconnexion ou `401`, garde `openSeq` sur `openPage`, reprise du titre normalisé après `savePage`, conservation du jeton existant sur erreur de formulaire de connexion, et combinaison du timeout réseau avec `AbortSignal`.
  - **B-29** : gestion d'échec du chargement dynamique de `TextBlock` avec bouton « Réessayer » (sans boucle infinie).
- **Optimisations complémentaires (`audit_perf.md`)** :
  - **A-01 / A-18** : `write_atomic_fast` (skip si inchangé, sans `fsync` redondant sur l'autosave), `canvas.json` compact (`serde_json::to_vec`) et `encode_hex` zéro-allocation (`assets.rs`, `sync.rs`, `users.rs`).
  - **A-06** : `tabliau-asset` (Tauri) refuse les GET sans `Range` > 100 Mo (`413`) et ajoute `Content-Length`, `Cache-Control` et `Content-Security-Policy`.
  - **A-09** : compression Brotli (`compression-br`) et validation `ETag` / `304 Not Modified` sur `serve_spa` et `/api/assets` dans `tabliau-server`.
  - **A-10 / A-17** : chargement dynamique paresseux de `TextBlock` (Tiptap/marked/turndown hors bundle initial) et `AbortController` sur la recherche de la barre latérale.
- **Renommage & icône** :
  - Projet renommé **Velin → Tabliau** (`tabliau-core`, `tabliau-server`, `dev.tabliau.app`, `TABLIAU_*`, `tabliau-asset`, `.tabliau/`) et nouvelle icône *Tablette de cire & stylet*.

### Corrigé & Optimisé (Suite au second audit 2026-12-22)
- **Sécurité multi-utilisateurs & intégrité (`bug_report.md`)** :
  - `tabliau-server` & `tabliau-core::users` : routes `/api/sync/*` strictement réservées aux administrateurs (`403` sinon), chargement *fail-closed* de `.tabliau/users.json` (`503` si corrompu au lieu d'un repli ouvert), protection contre la suppression du dernier admin/utilisateur, préservation des champs d'autorité (`id`, `owner`, `shared_with`, `sync`, `created_at`) lors de `PUT /api/page`, exigence `owner` ou `admin` pour partager/renommer/désactiver la synchro/supprimer un nœud, normalisation mono-ligne des titres (`sanitize_title`) et filtrage ACL avant `LIMIT` dans `/api/search`.
  - `apps/web` : flush des sauvegardes avant création ou suppression de page, purge du cache `/api/` du Service Worker (`tabliau-pwa-v3`) au changement de jeton/déconnexion, confirmation de suppression utilisateur et fallback de copie du jeton.
- **Optimisations (`audit_perf.md`)** :
  - Cache mémoire `UsersCache` invalidé par `mtime` dans `tabliau-server`, extraction rapide du titre `index.md` via `BufReader` dans `Vault::build_node`, retrait de `gc_page_assets` du chemin critique `save_page`, création du dossier `assets/` à la demande uniquement, `idx.rebuild` post-sync dans `spawn_blocking` côté Tauri, et debounce de `setTitle` (250 ms) sur Desktop.

### Ajouté
- **Blocs PDF avec miniature et visionneuse intégrée** :
  - `tabliau-core` & `tabliau-server` : support de `.pdf` (`application/pdf`) dans `assets.rs`, variante `BlockKind::Pdf` (`asset`, `title`, `thumbnail`, `page_count`) dans `model.rs`, aller-retour `markdown.rs`, indexation FTS5 (`index.rs`), préservation au GC (`vault.rs`) et en-tête CSP adapté à l'affichage PDF dans `tabliau-server`.
  - `apps/web` : génération locale de miniature PNG de la page 1 via `pdfjs-dist` chargé à la demande (`pdfThumb.ts`), composant `PdfBlock.svelte` (miniature, nombre de pages, glisser-déposer / `+ Média`), et modale visionneuse PDF dans `App.svelte`.
- **Liens et vidéos intégrés dans les blocs texte (`TextBlock`)** :
  - `apps/web/src/lib/tiptapMedia.ts` & `markdown.ts` : extensions Tiptap `TabliauLink` (liens cliquables `Ctrl/Cmd+clic` et collage d'URL sur sélection) et `TabliauVideo` (lecteur vidéo façade YouTube/Vimeo/PeerTube/Dailymotion/direct `.mp4`/`.webm` directement dans le texte, avec aller-retour Markdown `[▶ Titre](url)` dans `index.md`).
  - `TextBlock.svelte` : boutons `🔗` et `▶` dans la barre d'outils avec barre d'insertion inline (URL + libellé optionnel) et collage automatique d'URL au curseur (ex. après une liste à puces).
- **Réglages (Couleurs, Local, Serveur, Admin Web) & Partage multi-utilisateurs** :
  - `tabliau-core::users` & `vault` : gestion des utilisateurs dans `.tabliau/users.json` (jetons SHA-256, rôles `admin`/`user`), droits de partage par nœud (`owner`, `shared_with` avec accès `read`/`write` hérités) et filtrage de l'arborescence (`list_tree_for_user`).
  - `tabliau-server` & `src-tauri` : authentification multi-utilisateurs, routes `/api/me`, `/api/users`, `/api/admin/users`, `PATCH /api/node/share`, contrôle d'accès sur lecture/écriture/recherche, et commandes IPC `get_vault_info` / `set_node_sharing`.
  - `apps/web` : modale `⚙ Réglages` (`SettingsModal.svelte`) avec onglets **Couleurs** (Clair/Sombre + palettes + sélecteur libre), **Local** (infos coffre), **Serveur** (synchro Tauri ou jeton Web) et **Admin** (ajout/suppression d'utilisateurs en Web), plus modale de partage `👥` sur chaque carnet/section/page.
- **Flèches & connecteurs entre blocs (Desktop et Mobile)** :
  - `tabliau-core` : ajout de `CanvasEdge` (`id`, `from`, `to`, `label`, `color`, `style: solid|dashed`) dans `CanvasDoc` (`canvas.json`, rétrocompatible) et purge automatique des flèches orphelines lors de `reconcile_page`.
  - `apps/web` : rendu SVG en courbes de Bézier avec ancres adaptatives, mode connexion fluide sur Desktop (aperçu au curseur) et Mobile (touchez le bloc source → touchez le bloc cible via `↗` sur chaque bloc ou `+ Flèche`), étiquettes cliquables, bascule plein/pointillés, inversion de sens et suppression.
- **Fenêtre Desktop native & charte Nordique Tactile unifiée** :
  - `src-tauri` : fenêtre principale `main` configurée (`1280×800`, min `840×560`, centrée, fond de démarrage `#f1f3ef`), permissions `core:window:allow-set-title` et `core:window:allow-set-theme`, et scripts `desktop:dev` / `desktop:build`.
  - `apps/web` : synchronisation du thème Clair/Sombre de la fenêtre OS (`setTheme`) et du titre dynamique (`<Page> — Tabliau`) uniquement sur Desktop (`tabliauApi.isDesktopWindow()`).
- **Mode *local-only*, synchronisation sélective & gestion des nœuds (Lot 6)** :
  - `tabliau-core` : champ `sync: Option<bool>` héritable dans `_node.toml` (`NodeMeta`), résolution récursive (`is_node_synced_at`, `TreeNode.effective_sync`), filtrage du manifeste et du plan de synchro pour exclure les branches locales, renommage (`rename_node`), suppression récursive avec *tombstones* groupés (`delete_node`, `record_tombstones`) et nettoyage différé des assets orphelins (`gc_page_assets`).
  - `tabliau-server` & `src-tauri` : routes `PATCH /api/node/sync`, `PATCH /api/node/rename`, `DELETE /api/node` et commandes IPC Tauri correspondantes (`set_node_sync`, `rename_node`, `delete_node`).
  - `apps/web` : badge `Local` sur les nœuds non synchronisés, bouton de bascule `☁` / `⊘`, modales de renommage (`✎`) et de confirmation de suppression (`×`) dans l'arborescence.

### Corrigé & Optimisé (Suite à l'audit complet Hermes)
- **Correctifs critiques & sécurité (`bug_report.md`)** :
  - `apps/web` : stabilisation de l'éditeur Tiptap (`untrack(() => markdown)` dans `TextBlock.svelte` évitant la recréation à chaque frappe), sérialisation des sauvegardes en cours (`pendingSave` + flush `pagehide`/`visibilitychange`), normalisation du pinch/pan multi-touch (`Canvas.svelte`), scroll des blocs éditables préservé, accessibilité clavier/tactile (`TreeNodeItem.svelte`, `TextBlock.svelte`, `Sidebar.svelte`), timeout `AbortController` dans `api.ts` et Service Worker `network-first` sur la coquille HTML (`tabliau-pwa-v2`, exclusion `/api/assets` et `Range`).
  - `tabliau-core` : génération d'IDs aléatoires dans `new_block_id()`, durcissement `resolve_safe_node_path` (rejet chemins vides/cachés/symlinks) et `slugify` (80 chars, noms réservés Windows), round-trip Markdown avec échappement `[...]`/`(...)` et `source="local"` pour les vidéos locales, garde SSRF étendue (`::ffff:127.0.0.1`, CGNAT, DNS async, streaming byte-cap, blocage SVG/HTML), contrôle de `vault_id` et nettoyage des dossiers vides lors de la synchro, tolérance aux fichiers `_node.toml`/`canvas.json` corrompus et `PRAGMA busy_timeout = 5000`.
  - `tabliau-server` & `src-tauri` : routes `/api/*` et ressources statiques manquantes en `404` réel, en-têtes `nosniff`, `CSP sandbox`, `WWW-Authenticate: Bearer`, `Cache-Control: private, no-store` quand `TABLIAU_TOKEN` est actif, comparaison en temps constant du jeton, commandes Tauri asynchrones (`spawn_blocking`) et lecture `Range` par `File::seek` + `take` (`206`/`416`).
- **Optimisations (`audit_perf.md`)** :
  - Streaming HTTP `Range` sur `/api/assets` et `/api/sync/file`, compression gzip (`CompressionLayer`), cache SHA-256 `(size, mtime)` dans `.tabliau/hash_cache.json`, indexation FTS5 en flux sans accumulation mémoire, throttling `requestAnimationFrame` sur pan/drag/resize, `loading="lazy" decoding="async"` sur les images, `.dockerignore`, `Dockerfile` non-root (`USER tabliau`), et `[profile.release]` (`lto = "thin"`, `strip = true`).

### Ajouté
- **Thème « Nordique Tactile » & Ergonomie Mobile / Android (Lot 5)** :
  - Palette sauge/pierre avec bascule **Clair / Sombre** (`☀` / `☾`, persistée dans `localStorage` et initialisée via `prefers-color-scheme`) et coins généreux (`16px`).
  - Fil d'Ariane (`Carnet › Section`) dans l'en-tête, pastilles colorées par carnet et badge `V` dans la barre latérale.
  - Ergonomie mobile/Android : tiroir latéral coulissant (`☰`), barre d'outils tactile pleine largeur en bas, gestion des zones sûres (`env(safe-area-inset-top/bottom)`, `viewport-fit=cover`), `capabilities/default.json` étendu à `android`/`iOS`, build APK (`tauri android init` / `build --target aarch64`) et documentation dans `README.md`.

### Corrigé & Optimisé
- **Optimisations de performance P0/P1/P2 (`audit_perf.md`)** :
  - `tabliau-core` : `Vault::build_node` ne lit `index.md` que si `_node.toml` n'a pas de titre ; `sync::sha256_file` calcule le SHA-256 en streaming (`BufReader` 64 Kio).
  - `tabliau-server` : déport des I/O disque et SQLite via `tokio::task::spawn_blocking` (`run_blocking`) et en-têtes `Cache-Control: immutable` sur `/api/assets` et `assets/*`.
  - Frontend `apps/web` : état transitoire local `liveVp`/`liveBlock` pendant pan/pinch/drag/resize (commit unique au `pointerup`) et découpage `manualChunks` Vite (`editor`, `markdown`, `index`).
- **Correction complète des bugs pré-Android (`bug_report.md` §1–§4)** :
  - `src-tauri` : résolution du coffre via `app_data_dir()` (Android/Desktop), protocole custom streamé `tabliau-asset` avec support HTTP `Range` (`206 Partial Content`) et upload binaire brut via `tauri::ipc::Request` (suppression de `base64` et `Array.from`).
  - `tabliau-core::sync` & `tabliau-server` : propagation bidirectionnelle des suppressions par *tombstones* (`.tabliau/tombstones.json`, `DELETE /api/sync/file`).
  - Mode Web/PWA avec `TABLIAU_TOKEN` : prise en charge Bearer + `?token=` sur `GET /api/assets`, modale de connexion sur HTTP `401` et invalidation du cache `sw.js` sur mutations.
  - Éditeur & toile : barre d'outils Tiptap réactive (`txTick` dans `TextBlock.svelte`), remontée d'erreurs sur collage/drop/URL, `touch-action: none`, pinch-to-zoom multi-touch et poignées tactiles élargies.
- **Correctifs critiques (`bug_report.md` §1.1–1.2)** :
  - Capture des coordonnées et dimensions initiales (`origX`, `origY`, `origW`, `origH`) au `pointerdown` dans `BlockFrame.svelte` pour corriger l'accélération exponentielle du drag & resize.
  - Durcissement anti-SSRF dans `tabliau-core::media` : politique de redirection `Policy::custom` (max 5 hops) et vérification DNS (`verify_public_dns` + `is_safe_public_ip`) avant chaque requête.
- **Audit pré-Android** (`bug_report.md`, `audit_perf.md`) :
  - Sécurité SSRF dans `tabliau-core::media` (`is_safe_public_url` bloquant les hôtes/IP privés et locaux).
  - Fiabilité de sauvegarde dans `App.svelte` (flush à l'ouverture de page, séquence `saveSeq` anti-écrasement, `refreshTree` conditionnel) et mise à jour de `meta.title` dans `Vault::save_page`.
  - Synchronisation FTS5 incrémentale dans `tabliau-server` (`upsert_page` au lieu d'un `rebuild` complet à chaque fichier) et pool HTTP partagé (`OnceLock<Client>`).
  - Factorisation du code (`7 177 → 6 336` lignes, **-11,72 %**) via le composant `BlockFrame.svelte` et le nettoyage de `Canvas.svelte`, `vault.rs`, `markdown.rs` et `media.rs`.

### Ajouté
- **Auto-hébergement & Synchronisation (Lot 4)** :
  - `tabliau-core::sync` : génération de manifestes SHA-256 (`build_manifest`), calcul de plan différentiel Last-Write-Wins (`compute_sync_plan`) et client de synchronisation incrémentale (`sync_with_remote`).
  - `tabliau-server` : embarquement du frontend compilé via `rust-embed` (binaire unique auto-hébergeable), support de `TABLIAU_HOST`/`TABLIAU_PORT`/`TABLIAU_TOKEN` (authentification Bearer optionnelle) et endpoints `/api/sync/manifest` et `/api/sync/file`.
  - Déploiement conteneurisé : `Dockerfile` multi-stage et `docker-compose.yml`.
  - Mode PWA hors-ligne : `manifest.webmanifest`, `icon.svg` et Service Worker (`sw.js`) avec mise en cache des vues et assets.
  - Synchronisation Desktop : commande IPC `sync_with_server` et modale `⇄ Synchro` dans `App.svelte`.
- **Blocs riches Liens & Vidéos (Lot 3)** :
  - `tabliau-core::media` : détection d'URL vidéo (YouTube, Vimeo, PeerTube, Dailymotion, fichiers directs), extraction OpenGraph/Twitter/`<title>` et mise en cache locale des miniatures (`thumb_`) et favicons (`fav_`) dans `<page>/assets/` avec dégradation propre hors-ligne.
  - `tabliau-core::assets::mime_for_asset` partagé entre `tabliau-server` et `src-tauri` (incluant `.mp4`, `.webm`, `.ogv`), avec limite d'upload portée à 100 Mio.
  - Endpoints/commandes `POST /api/enrich` et `enrich_url` (IPC Tauri).
  - Composants `BookmarkBlock.svelte` (carte enrichie hors-ligne avec actualisation) et `VideoBlock.svelte` (lecture locale `<video controls>` et patron façade pour vidéos distantes avec montage d'`<iframe>` sandboxée à la demande si en ligne).
  - Collage direct d'URL (`Ctrl+V`), glisser-déposer de vidéos locales et dialogue `+ Lien / Vidéo` dans `Canvas.svelte`.
- **Toile infinie & Éditeur Duo Desktop / Web (Lot 2)** :
  - `tabliau-core` : résolution du coffre par défaut via `TABLIAU_VAULT` / `directories` (`default_vault_path`), lecture sécurisée d'assets (`read_page_asset`) et contenu de bienvenue (`ensure_starter_content`).
  - `tabliau-server` (`axum`) : API REST complète (`/api/tree`, `/api/containers`, `/api/pages`, `/api/page`, `/api/assets`, `/api/search`).
  - `src-tauri` : commandes IPC miroir pour le mode Desktop avec encodage `data:` des assets locaux.
  - Frontend Svelte 5 (`apps/web`) : client unifié Web/Tauri (`tabliauApi`), barre latérale pliable avec arborescence illimitée et recherche FTS5, toile 2D infinie (pan/zoom, double-clic pour créer un bloc), éditeur Tiptap avec barre d'outils contextuelle et conversion Markdown, blocs images (`Ctrl+V`, glisser-déposer, redimensionnement, légende, lightbox) et sauvegarde automatique.
- **Moteur *local-first* `tabliau-core` (Lot 1)** :
  - Écriture atomique sur disque (`fs_atomic`), génération de slugs compatibles français et protection contre la traversée de chemin.
  - Stockage dédupliqué dans `assets/` par préfixe SHA-256 sur 12 caractères hexadécimaux (`assets`).
  - Parseur, sérialiseur et réconciliateur bidirectionnel `index.md` ↔ `canvas.json` tolérant aux éditions manuelles et aux fichiers Markdown bruts sans ancre (`markdown`).
  - Gestionnaire de coffre `Vault` avec arborescence illimitée (carnets, sections, pages, sous-pages) et CRUD complet (`vault`).
  - Index plein texte SQLite FTS5 (`unicode61 remove_diacritics 2`) reconstructible à la volée depuis les fichiers sur disque (`index`).
- **Socle monorepo (Lot 0)** :
  - Workspace Rust avec `tabliau-core` (modèles Option B `VaultMeta`, `NodeMeta`, `CanvasDoc`, `CanvasBlock`, `BlockKind` : `text`/`image`/`bookmark`/`video`, `PageDoc`, générateurs ULID et tests unitaires) et `tabliau-server` (`axum` avec `GET /api/health`).
  - Frontend `apps/web` (Svelte 5, Vite 6, TypeScript strict, Tiptap / ProseMirror) avec un premier bloc texte monté sur une toile de départ.
  - Enveloppe `src-tauri` (Tauri v2 Desktop prêt pour le mobile via `mobile_entry_point` et commande `tabliau_version`).
- Initialisation du dépôt Tabliau et du cadre d'architecture (*local-first*, auto-hébergeable, format hybride `index.md` + `canvas.json` + `assets/`, backend Rust `axum`/`rusqlite`, frontend Svelte 5 / Tiptap, cible Desktop/Web via Tauri v2 puis Android).
