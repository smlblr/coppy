import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

import maccy_to_po as m  # noqa: E402
import pofile  # noqa: E402

REPO = Path(__file__).resolve().parents[3]
MACCY = m.maccy_dir()
needs_maccy = unittest.skipUnless((MACCY / "Maccy").is_dir(), "the Maccy checkout is not next to this repository")


@needs_maccy
class AgainstTheCheckout(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.maccy = m.Maccy(MACCY)
        _, cls.pot = pofile.parse((REPO / "po" / "coppy.pot").read_text(encoding="utf-8"))

    def po(self, code):
        _, entries = pofile.parse((REPO / "po" / f"{code}.po").read_text(encoding="utf-8"))
        return {e.key: e for e in entries}

    def test_the_commit_is_the_recorded_one(self):
        m.check_commit(MACCY, allow_other=False)

    def test_every_msgid_that_is_maccys_carries_maccys_text(self):
        for code in ("de", "tr", "zh_CN"):
            folder, po = m.locale_folder(code), self.po(code)
            matched = 0
            for entry in self.pot:
                if entry.msgid_plural is not None:
                    continue
                expected = self.maccy.resolve(entry.msgctxt, entry.msgid, folder)
                if expected and m.placeholders(expected) == m.placeholders(entry.msgid):
                    self.assertEqual(po[entry.key].msgstr, [expected], f"{code}: {entry.msgid!r}")
                    self.assertNotIn(m.MARKER, po[entry.key].translator_comments)
                    matched += 1
            self.assertGreater(matched, 60, code)

    def test_key_glyphs_are_rewritten(self):
        for code in m.LOCALES:
            for entry in self.po(code).values():
                self.assertFalse(any(g in s for s in entry.msgstr for g in "⌘⌥"), f"{code}: {entry.msgid!r}")

    def test_the_shared_english_values_carry_two_translations(self):
        pairs = {
            "de": [("clear", "clear_alert_confirm", "Clear")],
            "cs": [("clear", "clear_alert_confirm", "Clear")],
            "ar": [("clear", "clear_alert_confirm", "Clear")],
            "hu": [("Regex", "RegexpTab", "Regular expressions")],
            "tr": [("StorageSettings/Size", "PreviewItemView/Size", "Size:")],
            "zh_CN": [("StorageSettings/Size", "PreviewItemView/Size", "Size:")],
        }
        for code, groups in pairs.items():
            po = self.po(code)
            for first, second, msgid in groups:
                self.assertNotEqual(po[(first, msgid)].msgstr, po[(second, msgid)].msgstr, f"{code}: {msgid}")
                for ctx in (first, second):
                    self.assertTrue(po[(ctx, msgid)].translated, f"{code}: {ctx}")

    def test_a_shared_value_called_without_a_context_fails(self):
        with self.assertRaises(m.ConversionError):
            self.maccy.resolve(None, "Clear", "de")

    def test_a_refused_text_is_not_kept_as_a_machine_translation(self):
        entry = next(e for e in self.pot if e.msgid.startswith("Customize the behavior"))
        kept = self.po("ta")[entry.key]
        self.assertIn(m.MARKER, kept.translator_comments, "Maccy's garbled Tamil text was not used")
        self.assertEqual(m.placeholders(kept.msgstr[0]), m.placeholders(entry.msgid))

    def test_rerunning_changes_nothing(self):
        self.assertEqual(m.main(["--check"]), 0)


class Pure(unittest.TestCase):
    def test_placeholder_and_glyph_rewrites(self):
        self.assertEqual(m.normalise("Mit %@ und %1$@"), "Mit %s und %1$s")
        self.assertEqual(m.rewrite_glyphs("⌘, ⌥V"), "Ctrl, AltV")

    def test_strings_parser(self):
        parsed = m.parse_strings('"a" = "x\\ny \\"q\\" \\U2318";\n"b" = "";\n')
        self.assertEqual(parsed, {"a": 'x\ny "q" ⌘', "b": ""})

    def test_po_roundtrip(self):
        text = pofile.dump(["Language: de"], [pofile.Entry(msgid="a\nb", msgctxt="c", msgstr=['x"y'])], ["lead"])
        header, entries = pofile.parse(text)
        self.assertEqual(pofile.header_fields(header)["Language"], "de")
        self.assertEqual((entries[0].msgctxt, entries[0].msgid, entries[0].msgstr), ("c", "a\nb", ['x"y']))
        self.assertEqual(pofile.dump(["Language: de"], entries, ["lead"]), text)


if __name__ == "__main__":
    unittest.main()
