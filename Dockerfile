# Images are pinned by digest (Renovate bumps tag and digest together): a re-pushed tag cannot
# change what gets built.
# Builder, runtime and development.Dockerfile share one Debian release (13 "trixie"), so the
# binary links against the glibc and OpenSSL the runtime image ships (MAIR-741: Debian 12's
# distroless libssl3 is unpatched).
FROM rust:1.100-slim-trixie@sha256:24516ae4487ab804e3db145c93f7240e58e225587ab9b7c62ea31a218727bf67 AS builder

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
COPY crates/elearning/Cargo.toml crates/elearning/Cargo.toml
COPY crates/message/Cargo.toml crates/message/Cargo.toml
COPY crates/project/Cargo.toml crates/project/Cargo.toml
RUN mkdir src && echo "fn main() {}" > src/main.rs && touch src/lib.rs \
    && for crate in crates/*; do mkdir "$crate/src" && touch "$crate/src/lib.rs"; done \
    && cargo build --release --locked \
    && rm -rf src crates/*/src
# -----------------------------

COPY . .
# Make sure cargo rebuilds the crate instead of keeping the placeholder built above.
# The server, then the operations binary of the Core module (a workspace build at the root only
# builds the root package).
RUN touch src/main.rs src/lib.rs crates/*/src/lib.rs && cargo build --release --locked \
    && cargo build --release --locked -p core_api --bin invite_passwordless

# --- Stage 2: runtime (distroless, non-root) ---
# The `nonroot` variant runs as uid/gid 65532. `USER` is repeated numerically so
# Kubernetes can enforce `runAsNonRoot: true`. The API binds an unprivileged
# port (`PORT`, 3000+) and never writes to the filesystem. The binary stays
# owned by root (read + execute only for the runtime user).
FROM gcr.io/distroless/cc-debian13:nonroot@sha256:29ee70762214fe8190cea04ef1c0a84a8365879e047ce8f911ae5a5ab2355fa2
WORKDIR /app

COPY --from=builder /usr/src/app/target/release/mairie360_api /app/mairie360-api
# One-shot job inviting the accounts without a password (`kubectl exec ... -- /app/invite-passwordless`).
COPY --from=builder /usr/src/app/target/release/invite_passwordless /app/invite-passwordless

USER 65532:65532

CMD ["/app/mairie360-api"]
