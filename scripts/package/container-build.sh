#!/usr/bin/env bash
# Runs inside a build container (scripts/package/build.sh starts it): the release build, the staged
# files, the .deb and lintian. `DEB_VERSION` comes from build.sh; the repository is read-only at /src
# and everything written lands in `CARGO_TARGET_DIR`.
set -euo pipefail
cd /src

pkg-config --modversion gtk4 libadwaita-1
# COPPY_SKEW=1 is the upgrade-skew test package (build.sh --skew); stage.sh reads it too.
cargo build --release --locked -p coppy ${COPPY_SKEW:+--features protocol-skew-test}
ldd "$CARGO_TARGET_DIR/release/coppy" | grep -E "libgtk-4|libadwaita"
scripts/package/stage.sh >/dev/null
mkdir -p "$CARGO_TARGET_DIR/debian"
rm -f -- "$CARGO_TARGET_DIR"/debian/coppy_*.deb
cargo deb -p coppy --no-build --deb-version "${DEB_VERSION:?}" --output "$CARGO_TARGET_DIR/debian/"
deb="$(ls "$CARGO_TARGET_DIR"/debian/coppy_*.deb)"
dpkg-deb -f "$deb" Package Version Architecture Depends Recommends
echo "== lintian"
# Errors exit non-zero; the warnings are listed in packaging/README.md with their reasons.
lintian --no-tag-display-limit --display-info "$deb"
