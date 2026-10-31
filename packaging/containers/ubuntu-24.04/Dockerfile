# Build image for the ubuntu-24.04 package (TASK-4.1.2, ADR-022): the target's own GTK 4 and libadwaita
# headers, the pinned Rust toolchain, cargo-deb and lintian. The three Dockerfiles differ only in FROM.
FROM ubuntu:24.04

ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        build-essential ca-certificates curl gettext libadwaita-1-dev libglib2.0-dev-bin libgtk-4-dev \
        lintian pkg-config \
    && rm -rf /var/lib/apt/lists/*

# rust-toolchain.toml names the channel; cargo-deb is the version this machine uses. The toolchain
# lives in /opt so a read-only /src and a per-target CARGO_HOME volume at /cargo-home both work.
ARG RUST_CHANNEL=stable
ARG CARGO_DEB_VERSION=3.8.0
ARG BUILD_JOBS=4
ENV RUSTUP_HOME=/opt/rustup CARGO_HOME=/opt/cargo PATH=/opt/cargo/bin:$PATH CARGO_BUILD_JOBS=$BUILD_JOBS
RUN curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain $RUST_CHANNEL \
    && nice -n 10 cargo install cargo-deb --locked --version $CARGO_DEB_VERSION \
    && rm -rf /opt/cargo/registry /opt/cargo/git

# The host user's ids, so the target directory on the external disk is not root-owned; the base
# image's own uid 1000 user (Ubuntu's "ubuntu") makes way for it.
ARG UID=1000
ARG GID=1000
RUN (userdel -r ubuntu 2>/dev/null || true) \
    && (getent group $GID >/dev/null || groupadd -g $GID builder) \
    && useradd -m -u $UID -g $GID -s /bin/bash builder \
    && mkdir /cargo-home /target && chown $UID:$GID /cargo-home /target
USER builder
# rust-toolchain.toml lists components the minimal profile lacks and the read-only /opt/rustup cannot
# add; naming the toolchain keeps rustup from reading that file.
ENV CARGO_HOME=/cargo-home CARGO_TARGET_DIR=/target RUSTUP_TOOLCHAIN=$RUST_CHANNEL
WORKDIR /src
