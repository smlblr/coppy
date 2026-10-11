#!/usr/bin/env bash
# Install linuxxy@smlblr.github.io under a data directory and compile its GSettings schema.
# Does not enable the extension or touch dconf (TASK-0.2.3).
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
UUID="linuxxy@smlblr.github.io"
SRC="$REPO_ROOT/gnome-extension/$UUID"

DATA_DIR="${XDG_DATA_HOME:-$HOME/.local/share}"
while [[ $# -gt 0 ]]; do
    case "$1" in
        --data-dir)
            if [[ $# -lt 2 || -z "$2" ]]; then
                echo "usage: $0 [--data-dir DIR]" >&2
                exit 2
            fi
            DATA_DIR="$2"
            shift 2
            ;;
        *)
            echo "usage: $0 [--data-dir DIR]" >&2
            exit 2
            ;;
    esac
done

DEST="$DATA_DIR/gnome-shell/extensions/$UUID"
rm -rf "$DEST"
mkdir -p "$(dirname "$DEST")"
cp -R "$SRC" "$DEST"
glib-compile-schemas --strict "$DEST/schemas"
echo "$DEST"
