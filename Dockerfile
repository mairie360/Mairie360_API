# Images are pinned by digest (Renovate bumps tag and digest together): a re-pushed tag cannot
# change what gets built.
# Builder, runtime and development.Dockerfile share one Debian release (13 "trixie"), so the
# binary links against the glibc and OpenSSL the runtime image ships (MAIR-741: Debian 12's
# distroless libssl3 is unpatched).
FROM rust:1.100-slim-trixie@sha256:391b75c3f92c9be38199a8c5b93a4e05394f1b33e288aac99f327706f918a578 AS builder

RUN apt-get update && apt-get install -y --no-install-recommends \
    pkg-config \
    libssl-dev \
    curl \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /usr/src/app

# --- DEPENDENCY CACHE ---
# Build the dependencies alone first: this layer stays cached as long as Cargo.toml and Cargo.lock
# do not change, so a code change only recompiles the API itself.
# `--locked`: build exactly the reviewed `Cargo.lock`, fail instead of resolving new versions.
# The workspace needs the manifest of every module crate: one line per `crates/<module>`.
COPY Cargo.toml Cargo.lock ./
COPY crates/calendar/Cargo.toml crates/calendar/Cargo.toml
COPY crates/core/Cargo.toml crates/core/Cargo.toml
COPY crates/documents/Cargo.toml crates/documents/Cargo.toml
COPY crates/elearning/Cargo.toml crates/elearning/Cargo.toml
COPY crates/message/Cargo.toml crates/message/Cargo.toml
COPY crates/notification/Cargo.toml crates/notification/Cargo.toml
COPY crates/project/Cargo.toml crates/project/Cargo.toml
COPY crates/realtime_delivery/Cargo.toml crates/realtime_delivery/Cargo.toml
COPY crates/storage/Cargo.toml crates/storage/Cargo.toml
# MAIR-1490: when `Cargo.lock` changes, this layer is built again, but from the `target/` of the
# previous build, kept in the BuildKit cache mount `/cargo-target-cache` (restored by mairie360/CICD
# `docker-release` on the CI runner): only the crates whose version changed are compiled again. The
# mount is not part of the layer, so `target/` is copied in from it, built in place (same path, so
# cargo's fingerprints still match) and copied back. The layer still holds the whole `target/`, as
# before: a code change alone reuses it without touching the mount. An empty mount (a builder that
# never built this image) builds every dependency, as before. Above 4 GiB (stale versions add up
# from one bump to the next) the mount is emptied, so the cache saved by the CI stays small.
RUN --mount=type=cache,id=mairie360-api-target,target=/cargo-target-cache,sharing=locked \
    mkdir src && echo "fn main() {}" > src/main.rs && touch src/lib.rs \
    && for crate in crates/*; do mkdir "$crate/src" && touch "$crate/src/lib.rs"; done \
    && mkdir -p target && cp -a /cargo-target-cache/. target/ \
    && cargo build --release --locked \
    && rm -rf src crates/*/src \
    && find /cargo-target-cache -mindepth 1 -delete \
    && if [ "$(du -sm target | cut -f1)" -le 4096 ]; then cp -a target/. /cargo-target-cache/; fi
# -----------------------------

COPY . .
# Make sure cargo rebuilds the crate instead of keeping the placeholder built above.
RUN touch src/main.rs src/lib.rs crates/*/src/lib.rs && cargo build --release --locked

# --- Stage 2: runtime (distroless, non-root) ---
# The `nonroot` variant runs as uid/gid 65532. `USER` is repeated numerically so
# Kubernetes can enforce `runAsNonRoot: true`. The API binds an unprivileged
# port (`PORT`, 3000+) and never writes to the filesystem. The binary stays
# owned by root (read + execute only for the runtime user).
FROM gcr.io/distroless/cc-debian13:nonroot@sha256:147226966a55b5d45e282d5c504872f2b0abcc2ef2a3a7eba44f8e175f872bdd
WORKDIR /app

COPY --from=builder /usr/src/app/target/release/mairie360_api /app/mairie360-api
# `/app/mairie360-api document-check <bundle>` checks document templates (MAIR-1273): the CI of
# mairie360/Templates runs it from this image, with the Typst version and data contracts of the
# API that will read them.

USER 65532:65532

# glibc serves the 19 MiB argon2 buffers (password and backup-code hashes) from its per-thread
# arenas once it raised its mmap threshold, and keeps them when they are freed: under the k6 `core`
# load the API grew to 439 MiB and was OOM-killed under its 384 MiB limit. A fixed threshold (which
# also turns off the dynamic one) maps every allocation above 128 KiB on its own and gives it back
# to the system when it is freed: the same run peaked at 135 MiB.
ENV MALLOC_MMAP_THRESHOLD_=131072

CMD ["/app/mairie360-api"]
