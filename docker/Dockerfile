# syntax=docker/dockerfile:1

# Stage 1: Build the Web Panel bundle (dist/)
FROM node:20-bookworm-slim AS frontend
WORKDIR /app
COPY package.json package-lock.json ./
RUN npm ci
COPY index.html tsconfig.json vite.config.ts ./
COPY src ./src
COPY public ./public
RUN npm run build

# Stage 2: Build pure headless loors (--no-default-features: ZERO Tauri/WebKitGTK/GTK)
FROM rust:1-bookworm AS builder
WORKDIR /app
RUN apt-get update \
    && apt-get install -y --no-install-recommends pkg-config libssl-dev libdbus-1-dev \
    && rm -rf /var/lib/apt/lists/*
COPY src-tauri/Cargo.toml src-tauri/Cargo.lock src-tauri/build.rs ./src-tauri/
COPY src-tauri/src ./src-tauri/src
COPY src/types/workflow-contract.json ./src/types/workflow-contract.json
COPY src/app/miniapps/canvasLimits.json ./src/app/miniapps/canvasLimits.json
# The manual is compiled into the binary (the AI Architect reads it).
COPY docs/manual ./docs/manual
ARG CARGO_BUILD_JOBS=2
RUN cargo build --locked --release --no-default-features \
    --manifest-path src-tauri/Cargo.toml \
    --bin loors

# Stage 3: Minimal hardened runtime image (non-root user + bubblewrap sandbox)
FROM debian:bookworm-slim AS runtime
RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        ca-certificates \
        curl \
        git \
        bubblewrap \
        poppler-utils \
        libdbus-1-3 \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --create-home --home-dir /home/loors --shell /bin/bash loors \
    && mkdir -p /data /opt/loors \
    && chown -R loors:loors /data /opt/loors

COPY --from=builder /app/src-tauri/target/release/loors /usr/local/bin/loors
COPY --from=frontend /app/dist /opt/loors/dist

ENV LOORS_DATA_DIR=/data
ENV LOORS_SHELL_ISOLATION=linux-standard

USER loors
WORKDIR /data
VOLUME ["/data"]
EXPOSE 7700 7701

HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
    CMD curl -fsS http://127.0.0.1:7700/api/health || exit 1

ENTRYPOINT ["/usr/local/bin/loors"]
CMD ["serve", "--host", "0.0.0.0", "--port", "7700", "--dist", "/opt/loors/dist"]
