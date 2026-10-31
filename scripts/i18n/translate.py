#!/usr/bin/env python3
"""The two halves of translating a new string into all 42 locales (po/README.md).

  translate.py todo  <dir>   one <code>.json per locale listing the entries still empty
  translate.py apply <dir>   writes <dir>/<code>.json's translations into po/<code>.po

A todo file is {"locale", "nplurals", "items": [{"id", "msgctxt", "msgid", "msgid_plural", "where"}]};
the translator answers {"<id>": "text"} (a list of nplurals texts for a plural entry). `apply` only
fills entries that are empty, so a Maccy text can never be overwritten, marks each one
`# machine-translated`, and refuses a text whose placeholders differ from the msgid's.
"""

import argparse
import json
import re
import sys
from pathlib import Path

from maccy_to_po import LOCALES, MARKER, header_lines, leading_comments, nplurals
from pofile import dump, parse

REPO = Path(__file__).resolve().parents[2]
_BRACES = re.compile(r"\{[A-Za-z_]*\}")
_PRINTF = re.compile(r"%(?:\d+\$)?[sd]")


def tokens(text, c_format=True):
    """The `{}`/`{key}` tokens, and `%s`/`%d` too for a `c-format` entry (a date pattern's are not)."""
    found = _BRACES.findall(text)
    if c_format:
        found += _PRINTF.findall(text)
    return sorted(found)


def load(code, root=REPO):
    _, entries = parse((Path(root) / "po" / f"{code}.po").read_text(encoding="utf-8"))
    return entries


def todo(directory, root=REPO):
    _, pot = parse((Path(root) / "po" / "coppy.pot").read_text(encoding="utf-8"))
    references = {e.key: e.references for e in pot}
    index = {e.key: i for i, e in enumerate(pot)}
    Path(directory).mkdir(parents=True, exist_ok=True)
    total = 0
    for code in LOCALES:
        items = [
            {
                "id": index[e.key],
                "msgctxt": e.msgctxt,
                "msgid": e.msgid,
                "msgid_plural": e.msgid_plural,
                "where": [Path(r).name for r in references[e.key]],
            }
            for e in load(code, root)
            if not e.translated
        ]
        total += len(items)
        (Path(directory) / f"{code}.json").write_text(
            json.dumps({"locale": code, "nplurals": nplurals(code), "items": items}, ensure_ascii=False, indent=1),
            encoding="utf-8",
        )
    return total


def problems_in(entry, forms):
    """Why `forms` (the proposed msgstr list) is not acceptable for `entry`, or None."""
    if len(forms) != len(entry.msgstr):
        return f"needs {len(entry.msgstr)} text(s), got {len(forms)}"
    # Whitespace alone is a text only for a one-character msgid (the digit-grouping separator).
    if any(not isinstance(f, str) or f == "" or (not f.strip() and len(entry.msgid) != 1) for f in forms):
        return "an empty text"
    c_format = "c-format" in entry.flags
    wanted = tokens(entry.msgid, c_format)
    for form in forms:
        if entry.msgid_plural is not None:  # a form may leave out the count (Arabic's "no results")
            if not set(tokens(form, c_format)) <= set(wanted):
                return f"placeholders {tokens(form, c_format)} are not among {wanted}"
        elif tokens(form, c_format) != wanted:
            return f"placeholders {tokens(form, c_format)} differ from {wanted}"
        if "⌘" in form or "⌥" in form:
            return "a macOS key glyph"
    return None


def apply(directory, root=REPO, dry_run=False):
    _, pot = parse((Path(root) / "po" / "coppy.pot").read_text(encoding="utf-8"))
    failures, written = [], 0
    for code in LOCALES:
        path = Path(directory) / f"{code}.json"
        if not path.exists():
            continue
        answers = json.loads(path.read_text(encoding="utf-8"))
        entries = load(code, root)
        by_key = {e.key: e for e in entries}
        for raw_id, text in answers.items():
            source = pot[int(raw_id)]
            entry = by_key[source.key]
            forms = text if isinstance(text, list) else [text]
            if entry.translated:
                failures.append(f"{code} #{raw_id}: already translated, left alone")
                continue
            reason = problems_in(entry, forms)
            if reason:
                failures.append(f"{code} #{raw_id} {source.msgid[:40]!r}: {reason}")
                continue
            entry.msgstr = list(forms)
            if MARKER not in entry.translator_comments:
                entry.translator_comments.insert(0, MARKER)
            written += 1
        if not dry_run:
            (Path(root) / "po" / f"{code}.po").write_text(
                dump(header_lines(code), entries, leading_comments()), encoding="utf-8"
            )
    return written, failures


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("command", choices=["todo", "apply"])
    parser.add_argument("directory")
    parser.add_argument("--dry-run", action="store_true", help="apply: validate only, write nothing")
    args = parser.parse_args(argv)
    if args.command == "todo":
        print(f"{todo(args.directory)} entries to translate -> {args.directory}")
        return 0
    written, failures = apply(args.directory, dry_run=args.dry_run)
    print(f"{written} translations written")
    if failures:
        print("\n".join(failures), file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
