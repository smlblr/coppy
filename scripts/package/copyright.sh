#!/usr/bin/env bash
# Writes the package's /usr/share/doc/coppy/copyright (Debian machine-readable format 1.0) to $1:
# Coppy's own MIT notice and one paragraph per file of LICENSES/ (PROJECT-PLAN §16.2). The licence
# texts come from those files, so the package and About never disagree.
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
HEADER
    for name in Coppy Maccy fuse-swift SwiftHEXColors; do
        printf '\nLicense: MIT-%s\n' "$name"
        body "LICENSES/$name.txt"
    done
} >"$out"
