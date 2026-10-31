#!/usr/bin/env python3
"""Fails when any locale lacks a translation (ADR-016: "A missing translation fails verify.sh").

Per code in po/LINGUAS: `msgfmt --check --statistics` must report no untranslated and no fuzzy
message (msgfmt itself exits 0 on both), `msgcmp` against the .pot finds no missing msgid, every
msgstr keeps its msgid's placeholders, no entry is flagged fuzzy; and the extractor must reproduce
the committed .pot, so a new call without its 42 translations cannot pass. One line per failing
locale; exit status 1 when there is any.
"""

import os
import re
import subprocess
import sys
from collections import Counter
from pathlib import Path

from extract import extract_tree, pot_text
from pofile import parse
from translate import tokens

REPO = Path(__file__).resolve().parents[2]
# msgfmt translates the statistics sentence this check parses.
C_LOCALE = {**os.environ, "LC_ALL": "C"}


def locale_problems(code, root=REPO):
    po = root / "po" / f"{code}.po"
    problems = []
    fmt = subprocess.run(
        ["msgfmt", "--check", "--statistics", "-o", "/dev/null", str(po)],
        capture_output=True, text=True, env=C_LOCALE,
    )
    if fmt.returncode != 0:
        detail = [line for line in fmt.stderr.splitlines() if not re.match(r"\d+ translated", line)]
        problems.append("msgfmt --check failed: " + (detail[0] if detail else fmt.stderr.strip()))
    for word in ("untranslated", "fuzzy"):
        found = re.search(rf"(\d+) {word}", fmt.stderr)
        if found:
            problems.append(f"{found.group(1)} {word} message(s)")
    cmp = subprocess.run(["msgcmp", str(po), str(root / "po" / "coppy.pot")], capture_output=True, text=True, env=C_LOCALE)
    if cmp.returncode != 0:
        problems.append("msgcmp: " + cmp.stderr.strip().splitlines()[0])
    _, entries = parse(po.read_text(encoding="utf-8"))
    for entry in entries:
        if "fuzzy" in entry.flags:
            problems.append(f"fuzzy entry {entry.msgid[:40]!r}")
        for text in entry.msgstr:
            if not text:
                problems.append(f"empty form of {entry.msgid[:40]!r}")
                continue
            c_format = "c-format" in entry.flags
            ours, theirs = Counter(tokens(text, c_format)), Counter(tokens(entry.msgid, c_format))
            if entry.msgid_plural is None and ours != theirs or ours - theirs:
                problems.append(f"placeholders of {entry.msgid[:40]!r}: {sorted(ours)} vs {sorted(theirs)}")
    return problems


def main(root=REPO):
    root = Path(root)
    failures = []
    entries, extract_problems = extract_tree(root)
    if extract_problems:
        failures.append("extract: " + "; ".join(extract_problems))
    elif (root / "po" / "coppy.pot").read_text(encoding="utf-8") != pot_text(entries):
        failures.append("po/coppy.pot is out of date with the code: run scripts/i18n/merge.sh")
    for code in (root / "po" / "LINGUAS").read_text(encoding="utf-8").split():
        problems = locale_problems(code, root)
        if problems:
            failures.append(f"{code}: " + "; ".join(problems[:3]) + (f" (+{len(problems) - 3} more)" if len(problems) > 3 else ""))
    for line in failures:
        print(line, file=sys.stderr)
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
