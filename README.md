# Tabliau

Utilitaire de prise de notes *local-first*, open-source et auto-hébergeable, inspiré du mode toile infinie (*edgeless* / canvas libre) de Microsoft OneNote.

## Principes

- **Stockage ouvert sur disque** : arborescence de dossiers sans limite de profondeur (carnets, sections, pages), sans base de données propriétaire opaque.
- **Format hybride lisible (Option B)** : chaque page associe un fichier `index.md` (Markdown GFM directement lisible hors de Tabliau), un fichier `canvas.json` (coordonnées 2D, dimensions, z-index, types de blocs et flèches) et un sous-dossier `assets/` (images locales, miniatures en cache, PDF et vidéos locales).
- **Recherche rapide & reconstructible** : un index SQLite (FTS5) dérivé des fichiers permet la recherche plein texte instantanée tout en laissant les fichiers sur disque comme unique source de vérité.
- **Blocs riches hors-ligne et en ligne** :
  - **Texte** : édition riche via Tiptap (ProseMirror), avec insertion de liens et lecteurs vidéo inline sérialisés en Markdown.
  - **Images** : collage, glisser-déposer et stockage local dédupliqué dans `assets/`.
  - **PDF** : génération locale de miniature PNG (page 1 via `pdfjs-dist`) et visionneuse intégrée.
  - **Liens** : cartes enrichies (OpenGraph / oEmbed) avec protection anti-SSRF et mise en cache locale des miniatures (*magic bytes* vérifiés).
  - **Vidéos** : lecture locale native (streaming `Range`) et patron « façade » pour YouTube, Vimeo, Dailymotion et PeerTube.
  - **Flèches & connecteurs** : tracés SVG en courbes de Bézier entre blocs avec étiquettes, style plein/pointillés et ancrage adaptatif Desktop/Mobile.
- **Mode *local-only*, multi-utilisateurs & partage** :
  - Synchronisation sélective par carnet, section ou page (`☁` / `⊘`).
  - Authentification par **nom d'utilisateur + mot de passe** (Argon2id, sessions horodatées et cookie `HttpOnly` pour les médias) ou par jeton Bearer (`TABLIAU_TOKEN`).
  - Partage `read` / `write` héritable par nœud, onglet **Admin** Web (gestion utilisateurs + nettoyage des assets orphelins).

## Architecture technique

- **Backend & cœur** : Rust (`tabliau-core`, `tabliau-server` avec `axum` et `rusqlite`).
- **Frontend** : Svelte 5 + Vite + TypeScript + Tiptap (thème *Nordique Tactile* Clair/Sombre).
- **Cibles** : **Desktop (Tauri v2)**, **Web-app auto-hébergée (PWA / Docker)** et **Android (Tauri v2 Mobile)**.

## Auto-hébergement (Serveur & Docker)

```bash
# Build du frontend puis lancement du serveur binaire unique
cd apps/web && npm install && npm run build && cd ../..
TABLIAU_HOST=0.0.0.0 TABLIAU_PORT=3030 cargo run --release -p tabliau-server

# Ou via Docker Compose (avec HEALTHCHECK sur /api/health)
docker compose up -d
```

Variables d'environnement : `TABLIAU_VAULT`, `TABLIAU_HOST`, `TABLIAU_PORT`, `TABLIAU_TOKEN` (jeton Bearer optionnel).

## Tests & vérifications

```bash
# Frontend
cd apps/web && npm test && npm run check && npm run build

# Rust (workspace complet)
cargo check --workspace && cargo test --workspace && cargo clippy --workspace --all-targets -- -D warnings
```

## Développement & Build Android (Tauri v2 Mobile)

Prérequis sur la machine de build : Android SDK (`ANDROID_HOME`), Android NDK (`NDK_HOME`), Java 17+, cibles Rust Android et `tauri-cli` (`@tauri-apps/cli`) :

```bash
rustup target add aarch64-linux-android armv7-linux-androideabi

# Build APK release allégé (arm64-v8a, ~11 Mo)
./apps/web/node_modules/.bin/tauri android build --apk --target aarch64
```
