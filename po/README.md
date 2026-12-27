# po/ — Coppy's message catalogues

`coppy.pot` lists every msgid in the code; `<code>.po` is one locale of Maccy's 43 (English is the msgids), `LINGUAS` lists the 42 codes. The pipeline is ADR-016, the rule PROJECT-PLAN §3.5 as corrected by C-037 (the maintainer's planning records).

- **Source of Maccy's text:** the Maccy checkout at commit `e24f997` (`2.8.0` and two commits), read in place by `scripts/i18n/maccy_to_po.py` (`MACCY_DIR`, the path to that checkout). It is never copied into this repository; a different commit stops the script unless `--allow-other-commit`.
- **Regenerate:** `python3 scripts/i18n/extract.py && python3 scripts/i18n/maccy_to_po.py` from the repository root. Both are idempotent; a `.po` entry that comes from Maccy is never edited by hand — fix the script.
- **Entries without a Maccy text** (Linux-only strings, strings Coppy adapted, keys a Maccy locale never translated) are translated by whoever adds them, in all 42 locales, in the same commit, each with the translator comment `# machine-translated` (ADR-016). Never `#, fuzzy`: `msgfmt` drops it silently.
- **A string that Maccy translates twice** (same English, two keys) is called with `pgettext` and the Maccy key as context; a key name two tables share is written `Table/key` (`StorageSettings/Size`). The conversion script fails when such a text is called with plain `gettext`.
- **A table of msgids** is wrapped in `gettext_noop(...)` so the extractor finds them; a call that translates a variable carries `// i18n-dynamic: <where the msgids are marked>`.
- **Build and try:** `scripts/i18n/build.sh` prints the directory of the compiled catalogues; `LANG=en_US.UTF-8 LANGUAGE=de COPPY_LOCALEDIR=<that> cargo run -p coppy`.

## Adding or changing a string (ADR-016)

1. Write the code with `gettext("…")` (or `pgettext`/`ngettext`); the English text is the msgid. A changed msgid is a new msgid and arrives empty in every locale.
2. `scripts/i18n/merge.sh` — re-extracts `coppy.pot` and re-applies Maccy's texts, keeping the machine translations already in the `.po` files.
3. `python3 scripts/i18n/translate.py todo <dir>` writes one `<code>.json` per locale with the entries still empty. Translate each into `<dir>/<code>.json` as `{"<id>": "text"}` (a list for plural entries), keeping product names, commands, key names and placeholders as they are and never shortening a text to fit a layout (a layout is fixed in the layout). `python3 scripts/i18n/translate.py apply <dir>` writes them into the `.po` files with the `# machine-translated` marker and refuses a text whose placeholders differ (`--dry-run` only validates).
4. `scripts/i18n/check.sh` must pass; commit the code, `coppy.pot` and the 42 `.po` files together. `scripts/verify.sh` runs the check.
