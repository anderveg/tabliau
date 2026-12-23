# Étape 1 : Build du frontend Svelte 5
FROM node:22-alpine AS web-builder
WORKDIR /app/apps/web
COPY apps/web/package*.json ./
RUN npm ci
COPY apps/web/ ./
RUN npm run build

# Étape 2 : Compilation du serveur Rust (cache des dépendances + frontend embarqué)
FROM rust:1-slim-bookworm AS rust-builder
WORKDIR /app
RUN apt-get update && apt-get install -y --no-install-recommends pkg-config && rm -rf /var/lib/apt/lists/*
COPY Cargo.toml Cargo.lock ./
COPY crates/tabliau-core/Cargo.toml ./crates/tabliau-core/Cargo.toml
COPY crates/tabliau-server/Cargo.toml ./crates/tabliau-server/Cargo.toml
COPY src-tauri/Cargo.toml ./src-tauri/Cargo.toml
RUN mkdir -p crates/tabliau-core/src crates/tabliau-server/src src-tauri/src apps/web/dist \
    && touch crates/tabliau-core/src/lib.rs src-tauri/src/lib.rs src-tauri/src/main.rs \
    && echo "fn main() {}" > crates/tabliau-server/src/main.rs \
    && cargo build --release -p tabliau-server \
    && rm -rf crates/tabliau-core/src crates/tabliau-server/src

COPY crates/ ./crates/
COPY --from=web-builder /app/apps/web/dist ./apps/web/dist
RUN find crates -name "*.rs" -exec touch {} + && cargo build --release -p tabliau-server

# Étape 3 : Image finale minimale
FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --create-home --shell /usr/sbin/nologin tabliau \
    && mkdir -p /data && chown -R tabliau:tabliau /data
COPY --from=rust-builder /app/target/release/tabliau-server /usr/local/bin/tabliau-server

ENV TABLIAU_HOST=0.0.0.0
ENV TABLIAU_PORT=3030
ENV TABLIAU_VAULT=/data

USER tabliau
VOLUME ["/data"]
EXPOSE 3030

HEALTHCHECK --interval=30s --timeout=3s --start-period=5s --retries=3 \
    CMD bash -c 'exec 3<>/dev/tcp/127.0.0.1/${TABLIAU_PORT:-3030} && printf "GET /api/health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n" >&3 && head -n1 <&3 | grep -q "200"'

CMD ["tabliau-server"]
