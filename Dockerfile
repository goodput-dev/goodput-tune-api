# syntax=docker/dockerfile:1.7
#
# Two-stage build with a cached dependency layer.
#
# `COPY . .` before `cargo build` invalidates the whole dependency tree on any
# source change, so every image build recompiled ~400 crates from scratch.
# cargo-chef splits that: the recipe captures only the manifests, so the
# expensive dependency compile stays cached until Cargo.toml/Cargo.lock change.
#
# RUST_VERSION is driven by the *dependency tree*, not by our own MSRV. The
# aws-smithy/aws-sdk crates in Cargo.lock declare `rust-version = 1.91.1`, and
# cargo refuses to build below that. The original 1.85 pin could not build this
# tree at all; 1.90 still could not. Verified against 1.95.
#
# Raise this whenever a dependency bump raises its own MSRV — the failure is a
# hard cargo error at `chef cook`, not a subtle one.

ARG RUST_VERSION=1.95

FROM rust:${RUST_VERSION}-bookworm AS chef
WORKDIR /workspace
RUN cargo install cargo-chef --locked

FROM chef AS planner
COPY . .
RUN cargo chef prepare --recipe-path recipe.json

FROM chef AS builder
COPY --from=planner /workspace/recipe.json recipe.json
# Dependency-only build. Cached unless the manifests change.
RUN cargo chef cook --release --recipe-path recipe.json
COPY . .
RUN cargo build --locked --release -p onrup

FROM debian:bookworm-slim AS runtime
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/*
RUN useradd --uid 10001 --create-home --shell /usr/sbin/nologin onrup
COPY --from=builder /workspace/target/release/onrup /usr/local/bin/onrup
USER 10001:10001
EXPOSE 8080
ENTRYPOINT ["/usr/local/bin/onrup"]
CMD ["api"]
