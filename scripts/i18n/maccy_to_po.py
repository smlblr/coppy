#!/usr/bin/env python3
"""Writes po/<code>.po for Maccy's 42 non-English locales from po/coppy.pot and Maccy's `.strings`.

Source: the Maccy checkout at commit e24f997 (2.8.0 + 2 commits), read in place and never copied into this
repository (ADR-016). Where Maccy's English value equals a msgid exactly, that key's value in each
locale becomes the msgstr, with the macOS key glyphs rewritten (command -> Ctrl, option -> Alt) and
`%@` written `%s`. Every other entry keeps the translation already in the `.po`, which carries its
`# machine-translated` marker (scripts/i18n/README in po/README.md), or stays empty. Re-running on
an unchanged checkout rewrites every file byte for byte.

  MACCY_DIR   the checkout (default: ../../../Maccy from this repository)
"""

import argparse
import os
import re
import subprocess
import sys
from pathlib import Path

from pofile import Entry, dump, header_fields, parse, unquote

MACCY_COMMIT = "e24f997"
MARKER = "machine-translated"
REPO = Path(__file__).resolve().parents[2]

# Maccy's folder -> gettext code (the others keep their names).
FOLDER_TO_CODE = {"pt-BR": "pt_BR", "zh-Hans": "zh_CN", "zh-Hant": "zh_TW"}
LOCALES = (
    "ar be bn bs ca ckb cs de el eo es fa fi fr he hi hr hu id it ja km ko lt lv nb nl pl pt pt_BR "
    "ro ru sl sv ta th tr uk uz vi zh_CN zh_TW"
).split()
TABLES = {
    "Localizable": "Maccy/{loc}.lproj/Localizable.strings",
    "AdvancedSettings": "Maccy/Settings/{loc}.lproj/AdvancedSettings.strings",
    "AppearanceSettings": "Maccy/Settings/{loc}.lproj/AppearanceSettings.strings",
    "GeneralSettings": "Maccy/Settings/{loc}.lproj/GeneralSettings.strings",
    "IgnoreSettings": "Maccy/Settings/{loc}.lproj/IgnoreSettings.strings",
    "PinsSettings": "Maccy/Settings/{loc}.lproj/PinsSettings.strings",
    "StorageSettings": "Maccy/Settings/{loc}.lproj/StorageSettings.strings",
    "PreviewItemView": "Maccy/Views/{loc}.lproj/PreviewItemView.strings",
}
# GNU gettext's table (manual, "Plural forms"); one line per locale, never guessed per run.
_THREE_EAST = "nplurals=3; plural=(n%10==1 && n%100!=11 ? 0 : n%10>=2 && n%10<=4 && (n%100<10 || n%100>=20) ? 1 : 2);"
_TWO = "nplurals=2; plural=(n != 1);"
_TWO_FR = "nplurals=2; plural=(n > 1);"
_ONE = "nplurals=1; plural=0;"
PLURAL_FORMS = {
    "ar": "nplurals=6; plural=(n==0 ? 0 : n==1 ? 1 : n==2 ? 2 : n%100>=3 && n%100<=10 ? 3 : n%100>=11 ? 4 : 5);",
    "be": _THREE_EAST, "bs": _THREE_EAST, "hr": _THREE_EAST, "ru": _THREE_EAST, "uk": _THREE_EAST,
    "cs": "nplurals=3; plural=(n==1) ? 0 : (n>=2 && n<=4) ? 1 : 2;",
    "lt": "nplurals=3; plural=(n%10==1 && n%100!=11 ? 0 : n%10>=2 && (n%100<10 || n%100>=20) ? 1 : 2);",
    "lv": "nplurals=3; plural=(n%10==1 && n%100!=11 ? 0 : n != 0 ? 1 : 2);",
    "pl": "nplurals=3; plural=(n==1 ? 0 : n%10>=2 && n%10<=4 && (n%100<10 || n%100>=20) ? 1 : 2);",
    "ro": "nplurals=3; plural=(n==1 ? 0 : (n==0 || (n%100 > 0 && n%100 < 20)) ? 1 : 2);",
    "sl": "nplurals=4; plural=(n%100==1 ? 0 : n%100==2 ? 1 : n%100==3 || n%100==4 ? 2 : 3);",
    "fa": _TWO_FR, "fr": _TWO_FR, "pt_BR": _TWO_FR, "tr": _TWO_FR,
    "id": _ONE, "ja": _ONE, "km": _ONE, "ko": _ONE, "th": _ONE, "vi": _ONE, "zh_CN": _ONE, "zh_TW": _ONE,
}
_STRING = re.compile(r'"((?:[^"\\]|\\.)*)"\s*=\s*"((?:[^"\\]|\\.)*)"\s*;', re.DOTALL)


class ConversionError(Exception):
    pass


def nplurals(code):
    """How many `msgstr[n]` forms a plural entry of this locale carries."""
    return int(re.match(r"nplurals=(\d+)", PLURAL_FORMS.get(code, _TWO)).group(1))


def locale_folder(code):
    return next((folder for folder, c in FOLDER_TO_CODE.items() if c == code), code)


def maccy_dir():
    return Path(os.environ.get("MACCY_DIR") or REPO.parents[2] / "Maccy")


def check_commit(directory, allow_other):
    head = subprocess.run(
        ["git", "-C", str(directory), "rev-parse", "--short", "HEAD"], capture_output=True, text=True
    )
    if head.returncode != 0 or head.stdout.strip() != MACCY_COMMIT:
        message = f"the Maccy checkout {directory} is at {head.stdout.strip() or '?'}, not {MACCY_COMMIT}"
        if not allow_other:
            raise ConversionError(message + " (--allow-other-commit to convert anyway)")
        print("warning: " + message, file=sys.stderr)


def parse_strings(text):
    return {
        unquote_strings(key): unquote_strings(value) for key, value in _STRING.findall(text)
    }


def unquote_strings(body):
    out, i = [], 0
    while i < len(body):
        c = body[i]
        if c == "\\" and i + 1 < len(body):
            n = body[i + 1]
            if n in "Uu" and re.match(r"[0-9a-fA-F]{4}", body[i + 2:i + 6]):
                out.append(chr(int(body[i + 2:i + 6], 16)))
                i += 6
                continue
            out.append({"n": "\n", "t": "\t", "r": "\r"}.get(n, n))
            i += 2
        else:
            out.append(c)
            i += 1
    return "".join(out)


def normalise(value):
    """Maccy's `%@` is gettext's `%s` (ADR-016)."""
    return re.sub(r"%(\d+\$)?@", lambda m: f"%{m.group(1) or ''}s", value)


def placeholders(text):
    return sorted(re.findall(r"%(?:\d+\$)?[sd]|\{[A-Za-z_]*\}", text))


def rewrite_glyphs(value):
    return value.replace("⌘", "Ctrl").replace("⌥", "Alt")


class Maccy:
    """Every table of every locale: values[(table, key)][folder] -> text."""

    def __init__(self, directory):
        self.directory = Path(directory)
        self.values = {}
        self.rejected = []
        for table, pattern in TABLES.items():
            for path in sorted(self.directory.glob(pattern.format(loc="*"))):
                folder = path.parent.name.removesuffix(".lproj")
                for key, value in parse_strings(path.read_text(encoding="utf-8")).items():
                    if not value:  # an untranslated key: Maccy's `fi` lists them with ""
                        continue
                    self.values.setdefault((table, key), {})[folder] = normalise(value)
        self.folders = {f for per in self.values.values() for f in per} - {"en"}
        expected = {locale_folder(code) for code in LOCALES}
        if self.folders != expected:
            raise ConversionError(f"locale folders differ: {sorted(self.folders ^ expected)}")

    def keys_with_english(self, text):
        return [k for k, per in self.values.items() if per.get("en") == text]

    def keys_named(self, name):
        """A context is the Maccy key; `Table/key` where two tables use one key name (`Size`)."""
        if "/" in name:
            return [k for k in self.values if k == tuple(name.split("/", 1))]
        return [k for k in self.values if k[1] == name]

    def resolve(self, msgctxt, msgid, folder):
        """The Maccy translation for one entry and locale, None when Maccy has none.

        Raises ConversionError when two Maccy keys share the English text and differ in a locale but
        the call site does not say which (it must use pgettext with the Maccy key as context).
        """
        keys = self._keys_for(msgctxt, msgid)
        if not keys:
            return None
        values = {self.values[k][folder] for k in keys if folder in self.values[k]}
        if not values:
            return None
        value = rewrite_glyphs(next(iter(values)))
        if placeholders(value) != placeholders(msgid):
            self.rejected.append((folder, msgid))  # Maccy's own text is broken here (`ta`, Modifiers)
            return None
        return value

    def _keys_for(self, msgctxt, msgid):
        wanted = normalise(msgid)
        if msgctxt is not None:
            named = self.keys_named(msgctxt)
            if not named:
                return []
            if len(named) > 1:
                raise ConversionError(f"context {msgctxt!r} names several Maccy keys: {named}")
            if self.values[named[0]].get("en") != wanted:
                raise ConversionError(
                    f"{msgctxt!r}: Maccy's English is {self.values[named[0]].get('en')!r}, not {msgid!r}"
                )
            return named
        keys = self.keys_with_english(wanted)
        if "⌘" in wanted or "⌥" in wanted:
            raise ConversionError(f"msgid {msgid!r} carries a macOS key glyph: the code copied a Maccy hint")
        for folder in self.folders:
            distinct = {self.values[k][folder] for k in keys if folder in self.values[k]}
            if len(distinct) > 1:
                raise ConversionError(
                    f"{msgid!r} is Maccy's English for {[k[1] for k in keys]} and they differ in {folder}: "
                    "call pgettext with the Maccy key as context"
                )
        return keys


def convert_locale(code, pot_entries, maccy, existing):
    """Returns (entries, stats) for one locale; `existing` maps (ctx, msgid) -> Entry of the old .po."""
    folder = locale_folder(code)
    entries, stats = [], {"maccy": 0, "machine": 0, "empty": 0}
    for source in pot_entries:
        entry = Entry(
            msgid=source.msgid,
            msgctxt=source.msgctxt,
            msgid_plural=source.msgid_plural,
            msgstr=[""] * (nplurals(code) if source.msgid_plural is not None else 1),
            references=[],
            flags=list(source.flags),
        )
        before = len(maccy.rejected)
        translation = None if source.msgid_plural is not None else maccy.resolve(
            source.msgctxt, source.msgid, folder
        )
        rejected = set(maccy.rejected[before:])
        if translation:
            entry.msgstr = [translation]
            stats["maccy"] += 1
        else:
            old = existing.get(source.key)
            same_shape = old and old.msgid_plural == source.msgid_plural and len(old.msgstr) == len(entry.msgstr)
            # A Maccy text that was refused above sits unmarked in the old file: it is not ours to keep.
            refused_maccy = old and (folder, source.msgid) in rejected and MARKER not in old.translator_comments
            if same_shape and not refused_maccy:
                entry.msgstr = list(old.msgstr)
                entry.translator_comments = list(old.translator_comments)
            stats["machine" if entry.translated else "empty"] += 1
        entries.append(entry)
    return entries, stats


def header_lines(code):
    lines = [
        "Project-Id-Version: coppy",
        "PO-Revision-Date: 2026-10-31 00:00+0000",
        "Last-Translator: Maccy's translators, machine translation",
        f"Language-Team: {code}",
        f"Language: {code}",
        "MIME-Version: 1.0",
        "Content-Type: text/plain; charset=UTF-8",
        "Content-Transfer-Encoding: 8bit",
    ]
    if code in PLURAL_FORMS:
        lines.append(f"Plural-Forms: {PLURAL_FORMS[code]}")
    else:
        lines.append(f"Plural-Forms: {_TWO}")
    return lines


def leading_comments():
    return [
        f"Coppy translations. Entries without a marker come from Maccy {MACCY_COMMIT} "
        "(scripts/i18n/maccy_to_po.py, never edited by hand);",
        f"entries marked \"{MARKER}\" are machine translations that a person may replace (ADR-016).",
    ]


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--root", default=REPO)
    parser.add_argument("--allow-other-commit", action="store_true")
    parser.add_argument("--check", action="store_true", help="fail instead of writing when a file would change")
    args = parser.parse_args(argv)
    root = Path(args.root)
    try:
        directory = maccy_dir()
        check_commit(directory, args.allow_other_commit)
        maccy = Maccy(directory)
        _, pot_entries = parse((root / "po" / "coppy.pot").read_text(encoding="utf-8"))
        totals = {"maccy": 0, "machine": 0, "empty": 0}
        stale = []
        for code in LOCALES:
            target = root / "po" / f"{code}.po"
            existing = {}
            if target.exists():
                _, old = parse(target.read_text(encoding="utf-8"))
                existing = {e.key: e for e in old}
            entries, stats = convert_locale(code, pot_entries, maccy, existing)
            text = dump(header_lines(code), entries, leading_comments())
            if args.check:
                if not target.exists() or target.read_text(encoding="utf-8") != text:
                    stale.append(code)
            else:
                target.write_text(text, encoding="utf-8")
            for name, count in stats.items():
                totals[name] += count
        if stale:
            print(f"out of date: {' '.join(stale)} — run scripts/i18n/merge.sh", file=sys.stderr)
            return 1
        if not args.check:
            (root / "po" / "LINGUAS").write_text("".join(f"{c}\n" for c in sorted(LOCALES)), encoding="utf-8")
        for folder, msgid in sorted(set(maccy.rejected)):
            print(f"not used: Maccy's {folder} text for {msgid[:40]!r} has other placeholders", file=sys.stderr)
        print(f"{len(LOCALES)} locales: {totals['maccy']} from Maccy, {totals['machine']} kept, {totals['empty']} empty")
        return 0
    except ConversionError as error:
        print(f"maccy_to_po: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
