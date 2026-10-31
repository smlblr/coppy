#!/usr/bin/env bash
# Builds Coppy's release binary for one target inside that target's container (TASK-4.1.2, ADR-022):
#   python3 .agents/scripts/bounded.py -- project-code/coppy/scripts/package/build.sh ubuntu-24.04
# The repository is mounted read-only; the target dir goes to the external disk, `CARGO_HOME` to a
# named volume per target. The container gets `--cpus` equal to bounded.py's job count, because it
# ignores the host's `nice`.
set -euo pipefail

target="${1:-}"
case "$target" in
    ubuntu-24.04 | debian-13 | ubuntu-26.04) ;;
    *) echo "usage: build.sh ubuntu-24.04 | debian-13 | ubuntu-26.04" >&2; exit 2 ;;
esac
REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
# shellcheck source=lib.sh
source "$REPO_ROOT/scripts/package/lib.sh"

jobs="${CARGO_BUILD_JOBS:-4}"
guard_disks
image="coppy-build:$target"
target_dir="$(package_target_dir "$target")"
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

echo "== cargo build --release --locked ($jobs jobs, --cpus=$jobs)"
nice -n 10 docker run --rm --cpus="$jobs" --memory="${COPPY_BUILD_MEMORY:-8g}" \
    -v "$REPO_ROOT:/src:ro" -v "$target_dir:/target" -v "coppy-cargo-home-$target:/cargo-home" \
    -e "CARGO_BUILD_JOBS=$jobs" \
    "$image" bash -euo pipefail -c '
        pkg-config --modversion gtk4 libadwaita-1
        cargo build --release --locked -p coppy
        ldd /target/release/coppy | grep -E "libgtk-4|libadwaita"
    '
echo "== $target_dir/release/coppy"
