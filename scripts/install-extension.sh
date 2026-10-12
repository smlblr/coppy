#!/usr/bin/env bash
# Install one GNOME Shell extension under a data directory and compile its GSettings schema.
# Does not enable the extension or touch dconf (TASK-0.2.3).
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"

DATA_DIR="${XDG_DATA_HOME:-$HOME/.local/share}"
SOURCE=""
while [[ $# -gt 0 ]]; do
    case "$1" in
        --data-dir)
            if [[ $# -lt 2 || -z "$2" ]]; then
                echo "usage: $0 [--data-dir DIR] [--source DIR]" >&2
                exit 2
            fi
            DATA_DIR="$2"
            shift 2
            ;;
        --source)
            if [[ $# -lt 2 || -z "$2" ]]; then
                echo "usage: $0 [--data-dir DIR] [--source DIR]" >&2
                exit 2
            fi
            SOURCE="$2"
            shift 2
            ;;
        *)
            echo "usage: $0 [--data-dir DIR] [--source DIR]" >&2
            exit 2
            ;;
    esac
done

# Default: the product extension. `--source` installs any other tree (the spike extension lives in
# `spikes/gnome-extension/`, TASK-0.3.2) — the UUID always comes from that tree's metadata.json, or
# a spike would overwrite the product extension's directory.
if [[ -z "$SOURCE" ]]; then
    SOURCE="$REPO_ROOT/gnome-extension/linuxxy@smlblr.github.io"
fi
if [[ ! -f "$SOURCE/metadata.json" ]]; then
    echo "install-extension: $SOURCE has no metadata.json" >&2
    exit 2
fi
UUID="$(sed -n 's/.*"uuid"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$SOURCE/metadata.json" | head -n 1)"
if [[ -z "$UUID" ]]; then
    echo "install-extension: $SOURCE/metadata.json has no uuid" >&2
    exit 2
fi
# The UUID becomes a path that is removed next; "../.." would delete outside the extensions dir.
if [[ ! "$UUID" =~ ^[A-Za-z0-9._-]+@[A-Za-z0-9._-]+$ ]]; then
    echo "install-extension: $SOURCE/metadata.json has an invalid uuid: $UUID" >&2
    exit 2
fi

DEST="$DATA_DIR/gnome-shell/extensions/$UUID"
rm -rf "$DEST"
mkdir -p "$(dirname "$DEST")"
cp -R "$SOURCE" "$DEST"
# A spike extension may carry no schema at all (TASK-0.3.2).
if [[ -d "$DEST/schemas" ]]; then
    glib-compile-schemas --strict "$DEST/schemas"
fi
echo "$DEST"
