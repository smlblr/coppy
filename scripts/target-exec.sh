#!/usr/bin/env bash
# Sourced by a check script, first: with COPPY_TARGET set, re-runs that script inside the target's
# test image (TASK-4.3.1, ADR-022). The workspace is mounted at its host path, so every path the script
# computes stays valid; the target dir is per target on the external disk, never shared with this machine's.
# Without COPPY_TARGET (or inside the container) it does nothing.

coppy_reexec_in_target() {
    local script="$1"
    shift
    [[ -n "${COPPY_TARGET:-}" && -z "${COPPY_IN_CONTAINER:-}" ]] || return 0
    case "$COPPY_TARGET" in
        ubuntu-24.04 | debian-13 | ubuntu-26.04) ;;
        *) echo "COPPY_TARGET must be ubuntu-24.04, debian-13 or ubuntu-26.04, got '$COPPY_TARGET'" >&2; exit 2 ;;
    esac
    local repo_root workspace_root
    repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
    workspace_root="$(cd "$repo_root/../.." && pwd)"
    # shellcheck source=package/lib.sh
    source "$repo_root/scripts/package/lib.sh"
    guard_disks
    local image="coppy-test:$COPPY_TARGET" build_image="coppy-build:$COPPY_TARGET"
    local dockerfile="$repo_root/packaging/containers/$COPPY_TARGET/Dockerfile.test" hash
    docker image inspect "$build_image" >/dev/null 2>&1 || {
        echo "target-exec: $build_image is missing: run scripts/package/build.sh $COPPY_TARGET first" >&2
        exit 3
    }
    hash="$(sha256sum "$dockerfile" | cut -c1-16)"
    if [[ "$(docker image inspect --format '{{index .Config.Labels "coppy.dockerfile"}}' "$image" 2>/dev/null)" != "$hash" ]]; then
        echo "== building $image" >&2
        nice -n 10 docker build --label "coppy.dockerfile=$hash" -t "$image" -f "$dockerfile" "$repo_root/packaging/containers/$COPPY_TARGET" >&2
    fi
    local target_dir="$PACKAGE_TARGET_ROOT/coppy-test-$COPPY_TARGET" jobs="${CARGO_BUILD_JOBS:-4}"
    mkdir -p "$target_dir"
    # Only the harness's own contract and the flows' knobs cross; the host's session variables never do.
    local -a env_args=()
    local name
    while IFS= read -r name; do
        case "$name" in
            COPPY_TARGET | COPPY_TARGET_DIR | COPPY_EXTERNAL_DISK | COPPY_PACKAGE_TARGET_ROOT) ;;
            COPPY_* | E2E_*) env_args+=(-e "$name") ;;
        esac
    done < <(compgen -e)
    exec nice -n 10 docker run --rm --cpus="$jobs" --memory="${COPPY_TEST_MEMORY:-8g}" \
        --cap-drop=ALL --security-opt=no-new-privileges --pids-limit=4096 --shm-size=512m \
        -v "$workspace_root:$workspace_root" -v "$target_dir:/target" -v "coppy-cargo-home-$COPPY_TARGET:/cargo-home" \
        -e COPPY_IN_CONTAINER=1 -e "COPPY_TARGET=$COPPY_TARGET" -e "CARGO_BUILD_JOBS=$jobs" \
        "${env_args[@]}" -w "$repo_root" "$image" "$repo_root/scripts/container-entry.sh" "$script" "$@"
}
