# po/ — Coppy's message catalogues

`coppy.pot` lists every msgid in the code; `<code>.po` is one locale of Maccy's 43 (English is the msgids), `LINGUAS` lists the 42 codes. The pipeline is ADR-016 (`.agents/memory/decisions/`), the rule is PROJECT-PLAN §3.5 as corrected by C-037.

- **Source of Maccy's text:** the Maccy checkout at commit `f0b571e` (`2.8.0`), read in place by `scripts/i18n/maccy_to_po.py` (`MACCY_DIR`, default `../../../Maccy`). It is never copied into this repository; a different commit stops the script unless `--allow-other-commit`.
- **Regenerate:** `python3 scripts/i18n/extract.py && python3 scripts/i18n/maccy_to_po.py` from the repository root. Both are idempotent; a `.po` entry that comes from Maccy is never edited by hand — fix the script.
- **Entries without a Maccy text** (Linux-only strings, strings Coppy adapted, keys a Maccy locale never translated) are translated by whoever adds them, in all 42 locales, in the same commit, each with the translator comment `# machine-translated` (ADR-016). Never `#, fuzzy`: `msgfmt` drops it silently.
- **A string that Maccy translates twice** (same English, two keys) is called with `pgettext` and the Maccy key as context; a key name two tables share is written `Table/key` (`StorageSettings/Size`). The conversion script fails when such a text is called with plain `gettext`.
- **A table of msgids** is wrapped in `gettext_noop(...)` so the extractor finds them; a call that translates a variable carries `// i18n-dynamic: <where the msgids are marked>`.
- **Build and try:** `scripts/i18n/build.sh` prints the directory of the compiled catalogues; `LANG=en_US.UTF-8 LANGUAGE=de COPPY_LOCALEDIR=<that> cargo run -p coppy`.
