import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

import extract  # noqa: E402

FIXTURE = r'''
use gettextrs::{gettext, ngettext, pgettext};

fn shown() {
    let a = gettext("Planted plain");
    let b = pgettext("ctx", "Planted with context");
    let c = ngettext("{} planted", "{} planteds", 2);
    let d = maccy_label("Planted label:");
    let e = gettext("Escapes: \"quoted\" \u{2026} tab\there");
    // let f = gettext("Commented out");
    /* let g = gettext("Block commented"); */
    let h = gettext(r#"Raw "string""#);
    let lifetimes: &'static str = 'x'.to_string().leak();
}

#[cfg(test)]
mod tests {
    fn only_in_tests() {
        let _ = gettext("Inside a test module");
    }
}

#[cfg(test)]
mod ui_tests;
'''


def tree(files):
    root = Path(tempfile.mkdtemp())
    for name, text in files.items():
        path = root / "crates" / "app" / "src" / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
    return root


class ExtractTests(unittest.TestCase):
    def messages(self, files):
        entries, problems = extract.extract_tree(tree(files))
        return {(e.msgctxt, e.msgid): e for e in entries}, problems

    def test_planted_calls_are_found_and_the_others_are_not(self):
        found, problems = self.messages(
            {"lib.rs": FIXTURE, "ui_tests.rs": 'fn t() { gettext("In a declared test file"); }'}
        )
        self.assertEqual(problems, [])
        self.assertEqual(
            sorted(msgid for _, msgid in found),
            sorted([
                "Planted plain",
                "Planted with context",
                "{} planted",
                "Planted label:",
                'Escapes: "quoted" … tab\there',
                'Raw "string"',
            ]),
        )
        self.assertEqual(found[("ctx", "Planted with context")].msgid, "Planted with context")
        self.assertEqual(found[(None, "{} planted")].msgid_plural, "{} planteds")

    def test_a_desktop_template_contributes_its_comment_but_never_its_name(self):
        root = tree({"lib.rs": ""})
        data = root / "crates" / "app" / "data"
        data.mkdir(parents=True)
        (data / "x.desktop.in").write_text("[Desktop Entry]\nName=Brand\nComment=A comment\nExec=x\n", encoding="utf-8")
        entries, problems = extract.extract_tree(root)
        self.assertEqual(problems, [])
        self.assertEqual([e.msgid for e in entries], ["A comment"])
        self.assertEqual(entries[0].references, ["crates/app/data/x.desktop.in"])

    def test_a_non_literal_message_fails_unless_marked(self):
        _, problems = self.messages({"lib.rs": "fn f(m: &str) { gettext(m); }"})
        self.assertEqual(len(problems), 1)
        _, problems = self.messages({"lib.rs": "fn f(m: &str) { gettext(m); // i18n-dynamic: table\n}"})
        self.assertEqual(problems, [])

    def test_a_definition_is_not_a_call(self):
        found, problems = self.messages({"lib.rs": "pub fn maccy_label(msgid: &str) -> String { String::new() }"})
        self.assertEqual((found, problems), ({}, []))

    def test_references_name_every_file_without_line_numbers(self):
        found, _ = self.messages({"a.rs": 'fn a() { gettext("Same"); }', "b.rs": 'fn b() { gettext("Same"); }'})
        self.assertEqual(found[(None, "Same")].references, ["crates/app/src/a.rs", "crates/app/src/b.rs"])

    def test_format_flags(self):
        self.assertEqual(extract._format_flag("Select with %s pressed"), "c-format")
        self.assertEqual(extract._format_flag("%b %-d, %Y"), "no-c-format")
        self.assertIsNone(extract._format_flag("Plain"))


if __name__ == "__main__":
    unittest.main()
