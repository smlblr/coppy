import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

import check  # noqa: E402
import maccy_to_po as m  # noqa: E402
import pofile  # noqa: E402
import translate  # noqa: E402

REPO = Path(__file__).resolve().parents[3]

POT = pofile.dump(
    ["Project-Id-Version: coppy", "Content-Type: text/plain; charset=UTF-8"],
    [
        pofile.Entry(msgid="Hello %s", msgstr=[""], flags=["c-format"]),
        pofile.Entry(msgid="Plain", msgstr=[""]),
        pofile.Entry(msgid="{} result", msgid_plural="{} results", msgstr=["", ""]),
    ],
)


def sandbox(de_entries):
    root = Path(tempfile.mkdtemp())
    (root / "po").mkdir()
    (root / "po" / "coppy.pot").write_text(POT, encoding="utf-8")
    (root / "po" / "LINGUAS").write_text("de\n", encoding="utf-8")
    (root / "po" / "de.po").write_text(pofile.dump(m.header_lines("de"), de_entries), encoding="utf-8")
    return root


def good():
    return [
        pofile.Entry(msgid="Hello %s", msgstr=["Hallo %s"], flags=["c-format"], translator_comments=[m.MARKER]),
        pofile.Entry(msgid="Plain", msgstr=["Schlicht"], translator_comments=[m.MARKER]),
        pofile.Entry(msgid="{} result", msgid_plural="{} results", msgstr=["{} Ergebnis", "{} Ergebnisse"]),
    ]


class Check(unittest.TestCase):
    def test_a_complete_locale_passes(self):
        self.assertEqual(check.locale_problems("de", sandbox(good())), [])

    def test_each_kind_of_gap_is_named(self):
        for mutate, expected in [
            (lambda e: setattr(e[1], "msgstr", [""]), "untranslated"),
            (lambda e: e[1].flags.append("fuzzy"), "fuzzy"),
            (lambda e: setattr(e[0], "msgstr", ["Hallo"]), "placeholders"),
            (lambda e: setattr(e[0], "msgstr", ["Hallo %d"]), "placeholders"),
            (lambda e: setattr(e[2], "msgstr", ["{} Ergebnis", ""]), "empty form"),
            (lambda e: setattr(e[2], "msgstr", ["{} und {} Ergebnis", "{} Ergebnisse"]), "placeholders"),
        ]:
            entries = good()
            mutate(entries)
            problems = check.locale_problems("de", sandbox(entries))
            self.assertTrue(any(expected in p for p in problems), (expected, problems))

    def test_a_missing_msgid_is_named(self):
        root = sandbox(good()[:2])
        self.assertTrue(any("msgcmp" in p for p in check.locale_problems("de", root)))

    def test_the_committed_desktop_entry_is_the_template_merged_with_the_catalogues(self):
        entry = REPO / "crates/app/data/io.github.smlblr.Coppy.desktop"
        subprocess.run([str(REPO / "scripts/i18n/desktop.sh"), "--check"], check=True)
        lines = entry.read_text(encoding="utf-8").splitlines()
        self.assertEqual(sum(line.startswith("Comment[") for line in lines), 42)
        self.assertIn("Name=Coppy", lines)
        self.assertFalse(any(line.startswith("Name[") for line in lines))


class Translate(unittest.TestCase):
    def test_apply_fills_only_empty_entries_with_the_marker_and_refuses_bad_placeholders(self):
        entries = good()
        entries[1].msgstr = [""]
        entries[1].translator_comments = []
        entries[0].translator_comments = []  # a Maccy-style entry: translated, no marker
        root = sandbox(entries)
        answers = Path(tempfile.mkdtemp())
        (answers / "de.json").write_text(
            json.dumps({"0": "Überschrieben %s", "1": "Schlicht", "2": ["{} A", "{} B"]}), encoding="utf-8"
        )
        # the plural entry is already translated, entry 0 too: both are left alone and reported
        _, failures = translate.apply(answers, root)
        self.assertEqual(len(failures), 2)
        _, entries_after = pofile.parse((root / "po" / "de.po").read_text(encoding="utf-8"))
        by_id = {e.msgid: e for e in entries_after}
        self.assertEqual(by_id["Hello %s"].msgstr, ["Hallo %s"])
        self.assertEqual(by_id["Plain"].msgstr, ["Schlicht"])
        self.assertEqual(by_id["Plain"].translator_comments, [m.MARKER])
        self.assertEqual(by_id["Hello %s"].translator_comments, [])

        entries = good()
        entries[0].msgstr = [""]
        root = sandbox(entries)
        (answers / "de.json").write_text(json.dumps({"0": "Ohne Platzhalter"}), encoding="utf-8")
        _, failures = translate.apply(answers, root)
        self.assertEqual(len(failures), 1)
        self.assertIn("placeholders", failures[0])


@unittest.skipUnless((m.maccy_dir() / "Maccy").is_dir(), "the Maccy checkout is not next to this repository")
class MarkerCoverage(unittest.TestCase):
    def test_every_entry_that_is_not_maccys_carries_the_marker(self):
        maccy = m.Maccy(m.maccy_dir())
        _, pot = pofile.parse((REPO / "po" / "coppy.pot").read_text(encoding="utf-8"))
        for code in m.LOCALES:
            _, entries = pofile.parse((REPO / "po" / f"{code}.po").read_text(encoding="utf-8"))
            by_key = {e.key: e for e in entries}
            for source in pot:
                entry = by_key[source.key]
                from_maccy = (
                    source.msgid_plural is None
                    and maccy.resolve(source.msgctxt, source.msgid, m.locale_folder(code)) == entry.msgstr[0]
                )
                if from_maccy:
                    self.assertNotIn(m.MARKER, entry.translator_comments, f"{code}: {source.msgid!r}")
                else:
                    self.assertIn(m.MARKER, entry.translator_comments, f"{code}: {source.msgid!r}")


if __name__ == "__main__":
    unittest.main()
