#!/usr/bin/env bash
# Runs inside a build container (scripts/package/build.sh starts it): the release build, the staged
# files, the .deb and lintian. `DEB_VERSION` comes from build.sh; the repository is read-only at /src
# and everything written lands in `CARGO_TARGET_DIR`.
set -euo pipefail
cd /src

pkg-config --modversion gtk4 libadwaita-1
# COPPY_SKEW=1 is the upgrade-skew test package (build.sh --skew); stage.sh reads it too.
cargo build --release --locked ${COPPY_APP_FEATURES:-} -p coppy ${COPPY_SKEW:+--features protocol-skew-test}
ldd "$CARGO_TARGET_DIR/release/coppy" | grep -E "libgtk-4|libadwaita"
scripts/package/stage.sh >/dev/null
# The staged extension's protocol must match the build: a skew switch left in an environment must never
# put protocol 2 into a normal package (or the reverse).
want=1; [[ -z "${COPPY_SKEW:-}" ]] || want=2
grep -q "^export const PROTOCOL_VERSION = $want;" "$CARGO_TARGET_DIR/release/package-stage/extension/protocol.js" \
    || { echo "container-build.sh: the staged extension does not say PROTOCOL_VERSION = $want" >&2; exit 1; }
[[ -z "${COPPY_SKEW:-}" && "${DEB_VERSION:?}" == *+skew* ]] && { echo "container-build.sh: a +skew version without --skew" >&2; exit 1; }
mkdir -p "$CARGO_TARGET_DIR/debian"
rm -f -- "$CARGO_TARGET_DIR"/debian/coppy_*.deb
cargo deb -p coppy --no-build --deb-version "${DEB_VERSION:?}" --output "$CARGO_TARGET_DIR/debian/"
deb="$(ls "$CARGO_TARGET_DIR"/debian/coppy_*.deb)"
dpkg-deb -f "$deb" Package Version Architecture Depends Recommends
echo "== lintian"
# Errors exit non-zero; the warnings are listed in packaging/README.md with their reasons.
lintian --no-tag-display-limit --display-info "$deb"
