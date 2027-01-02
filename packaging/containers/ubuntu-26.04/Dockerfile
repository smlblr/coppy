# Build image for the ubuntu-26.04 package (TASK-4.1.2, ADR-022): the target's own GTK 4 and libadwaita
# headers, the pinned Rust toolchain, cargo-deb and lintian. The three Dockerfiles differ only in FROM.
# The base is pinned by digest (the tag's index on 2027-01-01); raise it before a release: packaging/README.md.
FROM ubuntu:26.04@sha256:a8417def3fc37c2d8cf513fe69ef871d415a45a27847779fae461c5047710edd

ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        build-essential ca-certificates curl gettext libadwaita-1-dev libglib2.0-dev-bin libgtk-4-dev \
        libgtk4-layer-shell-dev \
        lintian pkg-config \
    && rm -rf /var/lib/apt/lists/*

# The toolchain is an exact release and rustup-init is a versioned download checked against its
# published sha256, so two builds of one commit use the same compiler (rust-toolchain.toml says
# `stable` for development: raise the two together). cargo-deb is the version this machine uses.
# The toolchain lives in /opt so a read-only /src and a per-target CARGO_HOME volume both work.
ARG RUST_CHANNEL=1.99.1
ARG RUSTUP_VERSION=1.29.2
ARG RUSTUP_SHA256=5be191e8c70a5007074254cb74d78dbfdd25cd5a61c27de7b8e5410122ec24f4
ARG CARGO_DEB_VERSION=3.8.0
ARG BUILD_JOBS=4
ENV RUSTUP_HOME=/opt/rustup CARGO_HOME=/opt/cargo PATH=/opt/cargo/bin:$PATH CARGO_BUILD_JOBS=$BUILD_JOBS
RUN curl --proto '=https' --tlsv1.2 -fsSL -o /tmp/rustup-init \
        "https://static.rust-lang.org/rustup/archive/$RUSTUP_VERSION/x86_64-unknown-linux-gnu/rustup-init" \
    && echo "$RUSTUP_SHA256  /tmp/rustup-init" | sha256sum -c - \
    && chmod +x /tmp/rustup-init \
    && /tmp/rustup-init -y --profile minimal --default-toolchain $RUST_CHANNEL \
    && rm /tmp/rustup-init \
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
