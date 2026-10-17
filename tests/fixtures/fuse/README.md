# Fuse-swift 1.4.0 reference fixture (`TASK-2.1.2`, `MS-01`)

This directory holds the reference inputs and outputs for `linuxxy_core::search::fuse`, generated directly by [`fuse-swift`](https://github.com/krisk/fuse-swift) 1.4.0 at commit `26ba868691b2d8b7bf2b1322951eb591be70ccca` (MIT licence).

- **Route used:** Route A (`Package.swift` depending on `https://github.com/krisk/fuse-swift` at revision `26ba868691b2d8b7bf2b1322951eb591be70ccca`, built with `swift run` in the official Swift container).
- **Pinned container image:** `swift:6.0.3-noble@sha256:f19aea3f9a889df5884e1186e60be74869613477d99656b598c115a4b91af8a1`.
- **Files:**
  - `inputs.json` — 25 titles × 24 queries (600 fuzzy pairs) covering Maccy's `SearchTests`, ASCII typos, case, repeated letters, queries longer than titles, 33/64/65-character bit-width boundaries, emoji ZWJ, combining marks, CJK, Turkish `İıIi`, Greek final sigma, regex metacharacters, and 5,000/5,001/5,002-grapheme titles (`C-016`), plus 14 `exact_pairs` for the Foundation `.caseInsensitive` cross-check.
  - `expected.json` — deterministic JSON output (`JSONEncoder` with `.prettyPrinted` and `.sortedKeys`) committed and checked by `crates/core/tests/fuse_fixture.rs`.

## Regenerating `expected.json`

From the workspace root:

```bash
python3 .agents/scripts/bounded.py -- docker run --rm --user "$(id -u):$(id -g)" -e HOME=/tmp -v "$PWD/project-code/linuxxy/tests/fixtures/fuse:/work" -w /work swift:6.0.3-noble@sha256:f19aea3f9a889df5884e1186e60be74869613477d99656b598c115a4b91af8a1 bash -c 'swift run -c release --quiet fuse-fixture > expected.json'
```
