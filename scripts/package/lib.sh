#!/usr/bin/env bash
# Shared by the package scripts (TASK-4.1.2): where the per-target build outputs live and the two
# disk guards (the external disk the target dirs need, the root disk Docker fills).

# `COPPY_PACKAGE_TARGET_ROOT` is where the per-target target dirs go; the default is the external disk.
# `COPPY_EXTERNAL_DISK` is this machine's mount of the offload folder; the default is the udisks mount of SSD128.
EXTERNAL_DISK="${COPPY_EXTERNAL_DISK:-/run/media/${USER:-$(id -un)}/SSD128/linux-offload}"
PACKAGE_TARGET_ROOT="${COPPY_PACKAGE_TARGET_ROOT:-$EXTERNAL_DISK/cargo-target}"

package_target_dir() {
    echo "$PACKAGE_TARGET_ROOT/coppy-$1"
}

guard_disks() {
    if [[ ! -d "$PACKAGE_TARGET_ROOT" ]]; then
        echo "build.sh: $PACKAGE_TARGET_ROOT does not exist: mount SSD128 from Files (see $EXTERNAL_DISK/OKU-BENI.txt)." >&2
        exit 3
    fi
    local root free
    root="$(docker info --format '{{.DockerRootDir}}')"
    # Docker's data must not fill the disk: 8 GB free on its filesystem (`COPPY_DOCKER_MIN_FREE_GB` lowers it
    # when the images already exist, as on a machine whose home partition is nearly full).
    free="$(df --output=avail -BG "$(dirname "$root")" | tail -n 1 | tr -dc '0-9')"
    local min="${COPPY_DOCKER_MIN_FREE_GB:-8}"
    if [[ "$free" -lt "$min" ]]; then
        echo "build.sh: only ${free} GB free where Docker keeps its data ($root), ${min} needed; free space first (never prune images that are not ours)." >&2
        exit 3
    fi
}
