#!/usr/bin/env bash
set -euo pipefail

REPO="anderveg/tabliau"
INSTALL_DIR="${TABLIAU_INSTALL_DIR:-$HOME/.local/share/tabliau}"
BIN_DIR="${TABLIAU_BIN_DIR:-$HOME/.local/bin}"

echo "=== Tabliau Installateur / Moteur de Mise à Jour ==="

# Vérification des dépendances
check_dependency() {
    if ! command -v "$1" &> /dev/null; then
        echo "[ERREUR] Dépendance requise manquante : $1" >&2
        exit 1
    fi
}

echo "Vérification des dépendances système..."
check_dependency git
check_dependency curl
check_dependency cargo
check_dependency node
check_dependency npm

echo "Toutes les dépendances (git, curl, cargo, node, npm) sont présentes."

# Récupération ou mise à jour des sources
if [ -d "$INSTALL_DIR/.git" ]; then
    echo "Mise à jour du dépôt existant dans $INSTALL_DIR..."
    git -C "$INSTALL_DIR" fetch origin
    git -C "$INSTALL_DIR" reset --hard origin/master
else
    echo "Clonage du dépôt $REPO dans $INSTALL_DIR..."
    mkdir -p "$(dirname "$INSTALL_DIR")"
    git clone "https://github.com/$REPO.git" "$INSTALL_DIR"
fi

cd "$INSTALL_DIR"

echo "Construction du frontend (apps/web)..."
npm install --prefix apps/web
npm run build --prefix apps/web

echo "Compilation du serveur et des binaires Rust..."
cargo build --release

echo "Installation des binaires..."
mkdir -p "$BIN_DIR"
if [ -f "target/release/tabliau-server" ]; then
    cp target/release/tabliau-server "$BIN_DIR/"
    echo "Installé : $BIN_DIR/tabliau-server"
fi

echo "Installation terminée avec succès !"
echo "Assurez-vous que $BIN_DIR est présent dans votre PATH."
