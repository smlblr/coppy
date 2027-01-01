#!/usr/bin/env bash
# Writes the package's /usr/share/doc/coppy/copyright (Debian machine-readable format 1.0) to $1:
# Coppy's own MIT notice and one paragraph per file of LICENSES/ (PROJECT-PLAN §16.2). The MIT texts
# come from those files, so the package and About never disagree; the LGPL is named by its path in
# /usr/share/common-licenses, as Debian Policy §12.5 asks.
set -euo pipefail
cd "$(dirname "$0")/../.."
out="${1:?usage: copyright.sh <output file>}"

# A licence text as a copyright file's continuation lines: one leading space, blank lines as " .".
body() { sed -e 's/[[:space:]]*$//' -e 's/^$/./' -e 's/^/ /' "$1"; }

{
    cat <<'HEADER'
Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/
Upstream-Name: Coppy
Upstream-Contact: smlblr <samilblr@gmail.com>
Source: https://github.com/smlblr/coppy

Files: *
Copyright: 2026 smlblr
License: MIT-Coppy

Files: po/*
Copyright: 2025 Alex Rodionov
Comment: Coppy's translations are converted from Maccy's; Maccy's behaviour and algorithms are
 reimplemented in Coppy.
License: MIT-Maccy

Files: crates/core/src/search/fuse.rs
Copyright: 2017 Kirollos Risk <kirollos@gmail.com>
Comment: The fuzzy scorer is transcribed from fuse-swift 1.4.0.
License: MIT-fuse-swift

Files: crates/app/src/about.rs
Copyright: 2014 SwiftHEXColors contributors
Comment: The hex colour rule is reimplemented from SwiftHEXColors 1.4.1.
License: MIT-SwiftHEXColors

Files: crates/app/data/icons/hicolor/symbolic/apps/io.github.smlblr.Coppy-panel-edit-paste-paused-symbolic.svg
 crates/app/data/icons/hicolor/symbolic/apps/io.github.smlblr.Coppy-panel-edit-cut-paused-symbolic.svg
 crates/app/data/icons/hicolor/symbolic/apps/io.github.smlblr.Coppy-panel-mail-attachment-paused-symbolic.svg
Copyright: GNOME Project <https://www.gnome.org>
Comment: Derived from edit-paste-symbolic, edit-cut-symbolic and mail-attachment-symbolic of
 adwaita-icon-theme 50.0 (CC-BY-SA-3.0 or LGPL-3), used under the LGPL-3. Modified for Coppy on
 2026-10-22: a diagonal gap is cut out of each icon and a bar is drawn along it.
License: LGPL-3
HEADER
    for name in Coppy Maccy fuse-swift SwiftHEXColors; do
        printf '\nLicense: MIT-%s\n' "$name"
        body "LICENSES/$name.txt"
    done
    cat <<'LGPL'

License: LGPL-3
 On Debian systems, the complete text of the GNU Lesser General Public License version 3 is in
 /usr/share/common-licenses/LGPL-3, and the GNU General Public License version 3 it builds on is
 in /usr/share/common-licenses/GPL-3.
LGPL
} >"$out"
