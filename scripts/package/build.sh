#!/usr/bin/env bash
# Builds Coppy's release binary for one target inside that target's container (TASK-4.1.2, ADR-022):
#   CARGO_BUILD_JOBS=4 scripts/package/build.sh ubuntu-24.04
# The repository is mounted read-only; the target dir goes under `COPPY_PACKAGE_TARGET_ROOT`, `CARGO_HOME`
# to a named volume per target. The container gets `--cpus` equal to `CARGO_BUILD_JOBS`, because it
# ignores the host's `nice`.
# `--skew` (TASK-4.4.3) builds the upgrade-skew test package instead: the app speaks protocol 2 and
# accepts {1, 2}, the staged extension reports 2, the version is `<version>+skew~<target>`. It gets its
# own target dir and lands in `target-packages/<target>-skew/`, never beside the real package.
set -euo pipefail

target="${1:-}"
case "$target" in
    ubuntu-24.04 | debian-13 | ubuntu-26.04 | ubuntu-26.10) ;;
    *) echo "usage: build.sh ubuntu-24.04 | debian-13 | ubuntu-26.04 | ubuntu-26.10 [--skew]" >&2; exit 2 ;;
esac
skew=""
case "${2:-}" in
    "") ;;
    --skew) skew=1 ;;
    *) echo "usage: build.sh ubuntu-24.04 | debian-13 | ubuntu-26.04 | ubuntu-26.10 [--skew]" >&2; exit 2 ;;
esac
REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
# shellcheck source=lib.sh
source "$REPO_ROOT/scripts/package/lib.sh"

jobs="${CARGO_BUILD_JOBS:-4}"
guard_disks
image="coppy-build:$target"
target_dir="$(package_target_dir "$target${skew:+-skew}")"
mkdir -p "$target_dir"

# The image carries its Dockerfile's hash: an edited Dockerfile rebuilds it (layers are cached).
dockerfile="$REPO_ROOT/packaging/containers/$target/Dockerfile"
hash="$(sha256sum "$dockerfile" | cut -c1-16)"
if [[ "$(docker image inspect --format '{{index .Config.Labels "coppy.dockerfile"}}' "$image" 2>/dev/null)" != "$hash" ]]; then
    echo "== building $image (the first build downloads the base image and compiles cargo-deb)"
    nice -n 10 docker build --label "coppy.dockerfile=$hash" \
        --build-arg "UID=$(id -u)" --build-arg "GID=$(id -g)" --build-arg "BUILD_JOBS=$jobs" \
        -t "$image" "$REPO_ROOT/packaging/containers/$target"
fi

version="$(sed -n 's/^version = "\(.*\)"/\1/p' "$REPO_ROOT/Cargo.toml" | head -n 1)${skew:+"+skew"}~${target//-/}"
echo "== release build, package and lintian ($jobs jobs, --cpus=$jobs), version $version"
# No Plasma 6 and no gtk4-layer-shell there: that package has no KDE backend (ADR-025).
features=""
[[ "$target" != ubuntu-24.04 ]] || features=--no-default-features
nice -n 10 docker run --rm --cpus="$jobs" --memory="${COPPY_BUILD_MEMORY:-8g}" \
    --cap-drop=ALL --security-opt=no-new-privileges --pids-limit=2048 \
    -v "$REPO_ROOT:/src:ro" -v "$target_dir:/target" -v "coppy-cargo-home-$target:/cargo-home" \
    -e "CARGO_BUILD_JOBS=$jobs" -e "DEB_VERSION=$version" ${skew:+-e COPPY_SKEW=1} ${features:+-e "COPPY_APP_FEATURES=$features"} \
    "$image" /src/scripts/package/container-build.sh

# Exactly one package per target in the repository's ignored output directory.
out="$REPO_ROOT/target-packages/$target${skew:+-skew}"
mkdir -p "$out"
rm -f -- "$out"/coppy_*.deb
debs=("$target_dir"/debian/coppy_*.deb)
# A build script could leave a symlink where the package should be: copy a regular file only.
[[ ${#debs[@]} -eq 1 && -f "${debs[0]}" && ! -L "${debs[0]}" ]] || { echo "build.sh: expected exactly one regular .deb in $target_dir/debian" >&2; exit 1; }
cp -- "${debs[0]}" "$out/"
ls -l "$out"
