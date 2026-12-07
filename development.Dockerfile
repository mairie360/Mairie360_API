# Same toolchain as the production `Dockerfile`, pinned by digest.
FROM rust:1.100-trixie@sha256:81a87d0b3d296888fc77f27fa8cd09a17b211a77f029254cbd6e67d148ec4539 AS development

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
COPY --chown=dev:dev crates/elearning/Cargo.toml crates/elearning/Cargo.toml
COPY --chown=dev:dev crates/message/Cargo.toml crates/message/Cargo.toml
COPY --chown=dev:dev crates/project/Cargo.toml crates/project/Cargo.toml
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

EXPOSE 3000
CMD ["/usr/local/bin/entrypoint.sh"]
