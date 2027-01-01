#!/usr/bin/env bash
# Sourced by a check script, first: with COPPY_TARGET set, re-runs that script inside the target's
# test image (TASK-4.3.1, ADR-022). The repository and the evidence folder are mounted at their host paths,
# so every path the script computes stays valid; the target dir is per target, never shared with this machine's.
# Without COPPY_TARGET (or inside the container) it does nothing.

# Builds the target's test image when it is missing or its Dockerfile changed.
coppy_ensure_test_image() {
    local repo_root="$1"
    local image="coppy-test:$COPPY_TARGET" build_image="coppy-build:$COPPY_TARGET"
    local context="$repo_root/packaging/containers/$COPPY_TARGET" hash
    local dockerfile="$context/Dockerfile.test"
    docker image inspect "$build_image" >/dev/null 2>&1 || {
        echo "target-exec: $build_image is missing: run scripts/package/build.sh $COPPY_TARGET first" >&2
        exit 3
    }
    # Both files: the test image stands on the build image, whose change must reach it.
    hash="$(cat "$context/Dockerfile" "$dockerfile" | sha256sum | cut -c1-16)"
    if [[ "$(docker image inspect --format '{{index .Config.Labels "coppy.dockerfile"}}' "$image" 2>/dev/null)" != "$hash" ]]; then
        echo "== building $image" >&2
        nice -n 10 docker build --label "coppy.dockerfile=$hash" -t "$image" -f "$dockerfile" "$context" >&2
    fi
}

coppy_reexec_in_target() {
    local script="$1"
    shift
    [[ -n "${COPPY_TARGET:-}" && -z "${COPPY_IN_CONTAINER:-}" ]] || return 0
    case "$COPPY_TARGET" in
        ubuntu-24.04 | debian-13 | ubuntu-26.04 | ubuntu-26.10) ;;
        *) echo "COPPY_TARGET must be ubuntu-24.04, debian-13, ubuntu-26.04 or ubuntu-26.10, got '$COPPY_TARGET'" >&2; exit 2 ;;
    esac
    local repo_root
    repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
    # shellcheck source=package/lib.sh
    source "$repo_root/scripts/package/lib.sh"
    guard_disks
    local image="coppy-test:$COPPY_TARGET"
    coppy_ensure_test_image "$repo_root"
    local target_dir="$PACKAGE_TARGET_ROOT/coppy-test-$COPPY_TARGET" jobs="${CARGO_BUILD_JOBS:-4}"
    mkdir -p "$target_dir" "$COPPY_EVIDENCE_ROOT"
    # Ubuntu 24.04 has neither Plasma 6 nor gtk4-layer-shell: its app is the one its package ships (ADR-025).
    [[ "$COPPY_TARGET" != ubuntu-24.04 ]] || export COPPY_APP_FEATURES=--no-default-features
    # Only the harness's own contract and the flows' knobs cross; the host's session variables never do.
    local -a env_args=()
    local name
    while IFS= read -r name; do
        case "$name" in
            COPPY_TARGET | COPPY_TARGET_DIR | COPPY_PACKAGE_TARGET_ROOT) ;;
            COPPY_* | E2E_*) env_args+=(-e "$name") ;;
        esac
    done < <(compgen -e)
    # KWin takes screenshots only when it composites with OpenGL: COPPY_TEST_GPU=1 hands it a Mesa render
    # node, never NVIDIA's, whose driver the images lack.
    local -a gpu_args=()
    if [[ -n "${COPPY_TEST_GPU:-}" ]]; then
        local node
        for node in /sys/class/drm/renderD*; do
            [[ "$(cat "$node/device/vendor")" == 0x10de ]] && continue
            node="/dev/dri/$(basename "$node")"
            gpu_args=(--device "$node" --group-add "$(stat -c %g "$node")")
            break
        done
        [[ ${#gpu_args[@]} -gt 0 ]] || { echo "target-exec: COPPY_TEST_GPU=1 and no Mesa render node in /dev/dri" >&2; exit 3; }
    fi
    exec nice -n 10 docker run --rm ${gpu_args[@]+"${gpu_args[@]}"} --cpus="$jobs" --memory="${COPPY_TEST_MEMORY:-8g}" \
        --cap-drop=ALL --security-opt=no-new-privileges --pids-limit=4096 --shm-size=512m \
        -v "$repo_root:$repo_root" -v "$COPPY_EVIDENCE_ROOT:$COPPY_EVIDENCE_ROOT" -v "$target_dir:/target" -v "coppy-cargo-home-$COPPY_TARGET:/cargo-home" \
        -e COPPY_IN_CONTAINER=1 -e "COPPY_TARGET=$COPPY_TARGET" -e "CARGO_BUILD_JOBS=$jobs" \
        "${env_args[@]}" -w "$repo_root" "$image" "$repo_root/scripts/container-entry.sh" "$script" "$@"
}

# COPPY_DESKTOP (gnome default, kde) selects the desktop a check runs on (TASK-5.1.2). A KDE run needs a
# target, because KWin runs only in a test image. `gnome-only <reason>` names the skip and exits 0, so a
# KDE run never reports a GNOME check as passed.
coppy_desktop_gate() {
    local kind="$1" reason="${2:-}" script
    script="$(basename "$0")"
    case "${COPPY_DESKTOP:-gnome}" in
        gnome) return 0 ;;
        kde) ;;
        *) echo "COPPY_DESKTOP must be gnome or kde, got '$COPPY_DESKTOP'" >&2; exit 2 ;;
    esac
    [[ -n "${COPPY_TARGET:-}" ]] || { echo "$script: COPPY_DESKTOP=kde needs COPPY_TARGET=debian-13|ubuntu-26.04: this machine has no KWin" >&2; exit 2; }
    case "$kind" in
        gnome-only) echo "GNOME only: $script — $reason"; exit 0 ;;
    esac
}
