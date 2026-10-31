#!/usr/bin/env python3
"""Extracts Coppy's translatable strings from the Rust sources into po/coppy.pot.

`xgettext` has no Rust parser (GNU gettext 0.23.2: "language 'Rust' unknown"), so this reads the
calls itself: gettext, pgettext (context first), ngettext (singular and plural), the app's
`maccy_label` / `maccy_plabel` wrappers and `gettext_noop`, which marks a msgid that a table holds
and a wrapper translates later. Comments and `#[cfg(test)]` items are not read. A call whose
message is not a literal fails the run unless its line carries `i18n-dynamic`, so a msgid can never
be missed silently. Design: wbs-documents/v1.0-MVP/M3-*/Phase-3.4-*/PHASE-3.4-PLAN.md section 4.
"""

import argparse
import re
import sys
from pathlib import Path

from pofile import Entry, dump

# keyword -> (index of the context argument or None, message index, plural index or None)
KEYWORDS = {
    "gettext": (None, 0, None),
    "gettext_noop": (None, 0, None),
    "maccy_label": (None, 0, None),
    "pgettext": (0, 1, None),
    "maccy_plabel": (0, 1, None),
    "ngettext": (None, 0, 1),
}
DYNAMIC_MARKER = "i18n-dynamic"
# A desktop entry's `Name` is the product name and is never translated (TASK-4.1.1).
DESKTOP_KEYS = ("Comment", "GenericName", "Keywords")
_SIMPLE_ESCAPES = {"n": "\n", "t": "\t", "r": "\r", "0": "\0", "\\": "\\", '"': '"', "'": "'"}
_IDENT = re.compile(r"[A-Za-z_][A-Za-z0-9_]*")


def tokenize(src):
    """Yields (kind, value, line); kind is ident, str, comment (line comments) or punct."""
    i, line, n = 0, 1, len(src)
    while i < n:
        c = src[i]
        if c == "\n":
            line += 1
            i += 1
        elif c.isspace():
            i += 1
        elif src.startswith("//", i):
            end = src.find("\n", i)
            end = n if end < 0 else end
            yield "comment", src[i:end], line
            i = end
        elif src.startswith("/*", i):
            depth, i = 1, i + 2
            while i < n and depth:
                if src.startswith("/*", i):
                    depth, i = depth + 1, i + 2
                elif src.startswith("*/", i):
                    depth, i = depth - 1, i + 2
                else:
                    line += src[i] == "\n"
                    i += 1
        elif m := re.match(r'b?r(#*)"', src[i:]):
            hashes = m.group(1)
            end = src.find('"' + hashes, i + m.end())
            if end < 0:
                raise ValueError(f"unterminated raw string at line {line}")
            body = src[i + m.end():end]
            yield "str", body, line
            line += body.count("\n")
            i = end + 1 + len(hashes)
        elif c == '"' or (c == "b" and src.startswith('b"', i)):
            i += c == "b"
            start_line, i, out = line, i + 1, []
            while src[i] != '"':
                if src[i] == "\\":
                    nxt = src[i + 1]
                    if nxt in _SIMPLE_ESCAPES:
                        out.append(_SIMPLE_ESCAPES[nxt])
                        i += 2
                    elif nxt == "u":
                        end = src.index("}", i)
                        out.append(chr(int(src[i + 3:end].replace("_", ""), 16)))
                        i = end + 1
                    elif nxt == "x":
                        out.append(chr(int(src[i + 2:i + 4], 16)))
                        i += 4
                    elif nxt == "\n":
                        i += 2
                        line += 1
                        while src[i] in " \t\r\n":
                            line += src[i] == "\n"
                            i += 1
                    else:
                        raise ValueError(f"unknown escape \\{nxt} at line {line}")
                else:
                    line += src[i] == "\n"
                    out.append(src[i])
                    i += 1
            yield "str", "".join(out), start_line
            i += 1
        elif c == "'":
            if src[i + 1] == "\\":
                i = src.index("'", i + 3) + 1
            elif i + 2 < n and src[i + 2] == "'":
                i += 3
            else:  # a lifetime
                i += 1
        elif m := _IDENT.match(src, i):
            yield "ident", m.group(), line
            i = m.end()
        elif c.isdigit():
            while i < n and (src[i].isalnum() or src[i] == "_"):
                i += 1
        else:
            yield "punct", c, line
            i += 1


def _skip_item(tokens, i):
    """From just after an attribute: the index after the item it applies to, and its `mod` name."""
    depth, name = 0, None
    while i < len(tokens):
        kind, value, _ = tokens[i]
        if kind == "ident" and value == "mod" and i + 1 < len(tokens):
            name = tokens[i + 1][1]
        if kind == "punct" and value in "([":
            depth += 1
        elif kind == "punct" and value in ")]":
            depth -= 1
        elif kind == "punct" and value == ";" and depth == 0:
            return i + 1, name
        elif kind == "punct" and value == "{" and depth == 0:
            braces = 1
            i += 1
            while braces:
                if tokens[i][0] == "punct":
                    braces += tokens[i][1] == "{"
                    braces -= tokens[i][1] == "}"
                i += 1
            return i, None
        i += 1
    return i, name


def _is_cfg_test(tokens, i):
    shape = ["#", "[", "cfg", "(", "test", ")", "]"]
    return [t[1] for t in tokens[i:i + 7]] == shape


def _arguments(tokens, i):
    """Splits the argument tokens of the call whose `(` is tokens[i]; returns (args, end index)."""
    depth, args, current = 0, [], []
    while i < len(tokens):
        kind, value, _ = tokens[i]
        if kind == "punct" and value in "([{":
            depth += 1
            if depth > 1:
                current.append(tokens[i])
        elif kind == "punct" and value in ")]}":
            depth -= 1
            if depth == 0:
                if current:
                    args.append(current)
                return args, i + 1
            current.append(tokens[i])
        elif kind == "punct" and value == "," and depth == 1:
            args.append(current)
            current = []
        else:
            current.append(tokens[i])
        i += 1
    raise ValueError("unbalanced call")


def _literal(arg):
    arg = [t for t in arg if not (t[0] == "punct" and t[1] == "&")]
    return arg[0][1] if len(arg) == 1 and arg[0][0] == "str" else None


def extract_source(src, path):
    """Returns (messages, test_modules, problems) for one file's text."""
    tokens = list(tokenize(src))
    dynamic_lines = {line for kind, value, line in tokens if kind == "comment" and DYNAMIC_MARKER in value}
    code = [t for t in tokens if t[0] != "comment"]
    messages, test_modules, problems = [], set(), []
    i = 0
    while i < len(code):
        if _is_cfg_test(code, i):
            j = i + 7
            while code[j][1] == "#":  # further attributes of the same item
                j = _skip_item_attrs(code, j)
            i, name = _skip_item(code, j)
            if name:
                test_modules.add(name)
            continue
        kind, value, line = code[i]
        if kind == "ident" and value in KEYWORDS and i + 1 < len(code) and code[i + 1][1] == "(":
            previous = code[i - 1][1] if i else ""
            if previous != "fn":
                args, end = _arguments(code, i + 1)
                ctx_i, msg_i, plural_i = KEYWORDS[value]
                needed = [x for x in (ctx_i, msg_i, plural_i) if x is not None]
                literals = [_literal(args[x]) if x < len(args) else None for x in needed]
                if all(lit is not None for lit in literals):
                    by_role = dict(zip(needed, literals))
                    messages.append(
                        (by_role.get(ctx_i), by_role[msg_i], by_role.get(plural_i), str(path), line)
                    )
                elif line not in dynamic_lines:
                    problems.append(f"{path}:{line}: {value}() with a message that is not a literal")
        i += 1
    return messages, test_modules, problems


def _skip_item_attrs(tokens, i):
    depth = 0
    while True:
        value = tokens[i][1]
        depth += value == "["
        depth -= value == "]"
        i += 1
        if depth == 0 and value == "]":
            return i


def extract_tree(root):
    """Walks every `crates/*/src/**/*.rs`; returns (entries sorted for the .pot, problems)."""
    root = Path(root)
    files = sorted(root.glob("crates/*/src/**/*.rs"))
    per_file, skipped = {}, set()
    for path in files:
        rel = path.relative_to(root).as_posix()
        messages, test_modules, problems = extract_source(path.read_text(encoding="utf-8"), rel)
        per_file[rel] = (messages, problems)
        for name in test_modules:
            skipped.update({(path.parent / f"{name}.rs").relative_to(root).as_posix(),
                            (path.parent / name / "mod.rs").relative_to(root).as_posix()})
    entries, problems = {}, []
    for rel, (messages, file_problems) in per_file.items():
        if rel in skipped:
            continue
        problems.extend(file_problems)
        for ctx, msgid, plural, ref, _line in messages:
            entry = entries.setdefault((ctx, msgid), Entry(msgid=msgid, msgctxt=ctx, msgid_plural=plural))
            if entry.msgid_plural != plural:
                problems.append(f"{ref}: {msgid!r} used with two different plurals")
            if ref not in entry.references:
                entry.references.append(ref)
    for path in sorted(root.glob("crates/*/data/*.desktop.in")):
        rel = path.relative_to(root).as_posix()
        for line in path.read_text(encoding="utf-8").splitlines():
            key, _, value = line.partition("=")
            if key in DESKTOP_KEYS and value:
                entry = entries.setdefault((None, value), Entry(msgid=value))
                if rel not in entry.references:
                    entry.references.append(rel)
    for entry in entries.values():
        entry.references.sort()
        entry.msgstr = [""] * (2 if entry.msgid_plural is not None else 1)
        entry.flags = [_format_flag(entry.msgid)]
        entry.flags = [f for f in entry.flags if f]
    return sorted(entries.values(), key=lambda e: (e.msgctxt or "", e.msgid)), problems


def _format_flag(msgid):
    """`c-format` only where every `%` directive is `%s`, `%d` or `%%` (strftime patterns are not)."""
    directives = re.findall(r"%[^%\s]?%?", msgid)
    if not directives:
        return None
    return "c-format" if all(d in ("%s", "%d") for d in directives) else "no-c-format"


def pot_text(entries):
    header = [
        "Project-Id-Version: coppy",
        "Report-Msgid-Bugs-To: ",
        "MIME-Version: 1.0",
        "Content-Type: text/plain; charset=UTF-8",
        "Content-Transfer-Encoding: 8bit",
    ]
    comments = ["Coppy's message catalogue, generated by scripts/i18n/extract.py — do not edit."]
    return dump(header, entries, comments)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--root", default=Path(__file__).resolve().parents[2])
    parser.add_argument("--output", help="write the .pot here (default: po/coppy.pot)")
    parser.add_argument("--check", action="store_true", help="fail when the committed .pot differs")
    args = parser.parse_args(argv)
    entries, problems = extract_tree(args.root)
    if problems:
        print("\n".join(problems), file=sys.stderr)
        return 1
    text = pot_text(entries)
    target = Path(args.output) if args.output else Path(args.root) / "po" / "coppy.pot"
    if args.check:
        if not target.exists() or target.read_text(encoding="utf-8") != text:
            print(f"{target} is out of date: run scripts/i18n/merge.sh", file=sys.stderr)
            return 1
        return 0
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text(text, encoding="utf-8")
    print(f"{len(entries)} messages -> {target}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
