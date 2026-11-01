#!/usr/bin/env bash
# The desktop entry's translations (TASK-4.1.1): merges crates/app/data/io.github.smlblr.Coppy.desktop.in
# with po/*.po into the committed .desktop that the package, check-popup.sh and headless-shell.sh read.
# `--check` only compares: the committed file must equal the merge. `Name` is a product name and is
# not a keyword, so no locale is asked to translate it.
set -euo pipefail
cd "$(dirname "$0")/../.."

template=crates/app/data/io.github.smlblr.Coppy.desktop.in
entry=crates/app/data/io.github.smlblr.Coppy.desktop
merged="$(mktemp -t coppy-desktop.XXXXXX)"
trap 'rm -f "$merged"' EXIT
msgfmt --desktop --template="$template" -d po --keyword --keyword=Comment --keyword=GenericName --keyword=Keywords -o "$merged"
if [[ "${1:-}" == "--check" ]]; then
    cmp -s "$merged" "$entry" || { echo "$entry is out of date with $template and po/: run scripts/i18n/desktop.sh" >&2; exit 1; }
else
    cp "$merged" "$entry"
fi
