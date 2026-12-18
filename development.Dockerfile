# Same toolchain as the production `Dockerfile`, pinned by digest.
FROM rust:1.100-trixie@sha256:197e079cca950a0a98a9f397bc58ba4a2f5880904437a92cd43c02bf42245401 AS development

RUN apt update && apt install -y curl && rm -rf /var/lib/apt/lists/*
RUN cargo install cargo-watch --locked

# Run as an unprivileged user: it owns the sources, `target/` and the cargo registry cache so
# `cargo watch` can rebuild and Compose `develop.watch` can sync files into the container.
RUN useradd --create-home --uid 1000 dev \
    && mkdir -p /usr/src/mairie360 \
    && chown -R dev:dev /usr/src/mairie360 /usr/local/cargo
COPY --chmod=755 entrypoint.sh /usr/local/bin/entrypoint.sh
USER dev

# Must match the `develop.watch` targets of docker-compose.yml and entrypoint.sh
WORKDIR /usr/src/mairie360

# --- DEPENDENCY CACHE ---
# The workspace needs the manifest of every module crate: one line per `crates/<module>`.
COPY --chown=dev:dev Cargo.toml Cargo.lock ./
COPY --chown=dev:dev crates/calendar/Cargo.toml crates/calendar/Cargo.toml
COPY --chown=dev:dev crates/core/Cargo.toml crates/core/Cargo.toml
COPY --chown=dev:dev crates/documents/Cargo.toml crates/documents/Cargo.toml
COPY --chown=dev:dev crates/elearning/Cargo.toml crates/elearning/Cargo.toml
COPY --chown=dev:dev crates/message/Cargo.toml crates/message/Cargo.toml
COPY --chown=dev:dev crates/notification/Cargo.toml crates/notification/Cargo.toml
COPY --chown=dev:dev crates/project/Cargo.toml crates/project/Cargo.toml
COPY --chown=dev:dev crates/realtime_delivery/Cargo.toml crates/realtime_delivery/Cargo.toml
COPY --chown=dev:dev crates/storage/Cargo.toml crates/storage/Cargo.toml
RUN mkdir src && echo "fn main() {}" > src/main.rs \
    && for crate in crates/*; do mkdir "$crate/src" && touch "$crate/src/lib.rs"; done
# This layer stays cached as long as the manifests and Cargo.lock do not change
RUN cargo build --locked && rm -rf src crates/*/src
# -----------------------------

COPY --chown=dev:dev src ./src
COPY --chown=dev:dev crates ./crates
# The copied sources keep their host dates, older than the empty libraries built above: without
# this, cargo keeps those empty libraries and the first build fails on every module.
RUN touch src/main.rs src/lib.rs crates/*/src/lib.rs

# glibc serves the 19 MiB argon2 buffers (password and backup-code hashes) from its per-thread
# arenas once it raised its mmap threshold, and keeps them when they are freed: under the k6 `core`
# load the API grew to 439 MiB and was OOM-killed under its 384 MiB limit. A fixed threshold (which
# also turns off the dynamic one) maps every allocation above 128 KiB on its own and gives it back
# to the system when it is freed: the same run peaked at 135 MiB.
ENV MALLOC_MMAP_THRESHOLD_=131072
EXPOSE 3000
CMD ["/usr/local/bin/entrypoint.sh"]
