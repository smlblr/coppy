use gtk4::gio;
use gtk4::gio::prelude::SettingsExt;

pub const SCHEMA_ID: &str = "io.github.smlblr.Coppy";

/// When a changed key takes effect (TASK-3.2.1). One effect per key: the earliest point at which
/// the change is guaranteed to be visible, so a Preferences row only has to write the key.
#[allow(dead_code)] // the test-only record until Phase-3.3's settings rows read it
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    /// The next `SelectionChanged` snapshot.
    NextCapture,
    /// The next `History::add` (or start-up trim).
    NextAdd,
    /// The next popup opening through `PopupSettings::from_settings`.
    NextOpening,
    /// While the app runs, without reopening anything.
    Immediate,
    /// Not this phase; the named task or milestone reads it.
    Deferred(&'static str),
}

/// How a key's live application is proved (TASK-3.2.1-R1): the test that changes it in a running
/// app and sees the effect, or why it needs none. A key with neither fails the completeness test.
#[allow(dead_code)] // read by the completeness tests and, later, the Preferences rows
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Proof {
    /// A test in this binary (`cargo test -- --list` names it), the point it proves named by the
    /// test itself.
    Test(&'static str),
    /// No test is needed; the key is read at its point of use, and the reason says where.
    Reason(&'static str),
}

#[allow(dead_code)] // see Effect
pub struct KeyEffect {
    pub key: &'static str,
    pub effect: Effect,
    pub owner: &'static str,
    pub proof: Proof,
}

/// §4.4's complete schema. The completeness test fails when the schema and this table drift.
#[allow(dead_code)] // see Effect
pub const KEY_EFFECTS: &[KeyEffect] = &[
    KeyEffect {
        key: "history-size",
        effect: Effect::NextAdd,
        owner: "TASK-3.2.1",
        proof: Proof::Test(
            "capture_tests::live_settings_apply_at_the_next_capture_add_and_symbol_change",
        ),
    },
    KeyEffect {
        key: "history-max-megabytes",
        effect: Effect::NextAdd,
        owner: "TASK-3.2.1",
        proof: Proof::Reason(
            "read at each add; the byte budget read is capture_settings::tests::history_settings_mappings_and_fallbacks",
        ),
    },
    KeyEffect {
        key: "sort-by",
        effect: Effect::NextAdd,
        owner: "TASK-3.2.1",
        proof: Proof::Test(
            "capture_tests::live_settings_apply_at_the_next_capture_add_and_symbol_change",
        ),
    },
    KeyEffect {
        key: "enabled-types",
        effect: Effect::NextCapture,
        owner: "TASK-3.2.1",
        proof: Proof::Test(
            "capture_tests::live_settings_apply_at_the_next_capture_add_and_symbol_change",
        ),
    },
    KeyEffect {
        key: "search-mode",
        effect: Effect::NextOpening,
        owner: "TASK-3.2.1",
        proof: Proof::Test(
            "popup::settings::tests::every_presentation_key_applies_at_the_next_opening",
        ),
    },
    KeyEffect {
        key: "paste-by-default",
        effect: Effect::Immediate,
        owner: "TASK-3.2.1",
        proof: Proof::Test(
            "popup::settings::tests::every_presentation_key_applies_at_the_next_opening",
        ),
    },
    KeyEffect {
        key: "remove-formatting-by-default",
        effect: Effect::NextOpening,
        owner: "TASK-3.2.1",
        proof: Proof::Test(
            "popup::settings::tests::every_presentation_key_applies_at_the_next_opening",
        ),
    },
    KeyEffect {
        key: "popup-position",
        effect: Effect::NextOpening,
        owner: "TASK-3.2.1",
        proof: Proof::Test(
            "popup::settings::tests::every_presentation_key_applies_at_the_next_opening",
        ),
    },
    KeyEffect {
        key: "popup-screen",
        effect: Effect::NextOpening,
        owner: "TASK-3.2.1",
        proof: Proof::Test(
            "popup::settings::tests::every_presentation_key_applies_at_the_next_opening",
        ),
    },
    KeyEffect {
        key: "window-size",
        effect: Effect::NextOpening,
        owner: "TASK-3.2.1",
        proof: Proof::Test(
            "popup::settings::tests::every_presentation_key_applies_at_the_next_opening",
        ),
    },
    KeyEffect {
        key: "window-position",
        effect: Effect::NextOpening,
        owner: "TASK-3.2.1",
        proof: Proof::Test(
            "popup::settings::tests::every_presentation_key_applies_at_the_next_opening",
        ),
    },
    KeyEffect {
        key: "pin-to",
        effect: Effect::NextOpening,
        owner: "TASK-3.2.1",
        proof: Proof::Test(
            "capture_tests::every_ignore_and_shortcut_key_applies_at_the_next_capture",
        ),
    },
    KeyEffect {
        key: "image-max-height",
        effect: Effect::NextOpening,
        owner: "TASK-3.2.1",
        proof: Proof::Test(
            "popup::settings::tests::every_presentation_key_applies_at_the_next_opening",
        ),
    },
    KeyEffect {
        key: "open-preview-automatically",
        effect: Effect::NextOpening,
        owner: "TASK-3.2.1",
        proof: Proof::Test(
            "popup::settings::tests::every_presentation_key_applies_at_the_next_opening",
        ),
    },
    KeyEffect {
        key: "preview-delay",
        effect: Effect::NextOpening,
        owner: "TASK-3.2.1",
        proof: Proof::Test(
            "popup::settings::tests::every_presentation_key_applies_at_the_next_opening",
        ),
    },
    KeyEffect {
        key: "preview-width",
        effect: Effect::NextOpening,
        owner: "TASK-3.2.1",
        proof: Proof::Test(
            "popup::settings::tests::every_presentation_key_applies_at_the_next_opening",
        ),
    },
    KeyEffect {
        key: "color-scheme",
        effect: Effect::Immediate,
        owner: "TASK-3.3.1",
        proof: Proof::Test(
            "color_scheme::tests::each_value_maps_to_its_scheme_and_an_unknown_one_follows_the_system",
        ),
    },
    KeyEffect {
        key: "highlight-match",
        effect: Effect::NextOpening,
        owner: "TASK-3.2.1",
        proof: Proof::Test(
            "popup::settings::tests::every_presentation_key_applies_at_the_next_opening",
        ),
    },
    KeyEffect {
        key: "show-special-symbols",
        effect: Effect::Immediate,
        owner: "TASK-3.2.1",
        proof: Proof::Test(
            "capture_tests::live_settings_apply_at_the_next_capture_add_and_symbol_change",
        ),
    },
    KeyEffect {
        key: "show-in-panel",
        effect: Effect::Immediate,
        owner: "TASK-3.2.4",
        proof: Proof::Test("capture_tests::show_in_panel_off_unregisters_the_item"),
    },
    KeyEffect {
        key: "menu-icon",
        effect: Effect::Immediate,
        owner: "TASK-3.2.4",
        proof: Proof::Test("capture_tests::the_paused_glyph_follows_every_capture_off_state"),
    },
    KeyEffect {
        key: "show-recent-copy-in-panel",
        effect: Effect::Immediate,
        owner: "TASK-3.2.4",
        proof: Proof::Test(
            "capture_tests::the_panel_menu_publishes_labels_types_and_the_ayatana_label",
        ),
    },
    KeyEffect {
        key: "show-search",
        effect: Effect::NextOpening,
        owner: "TASK-3.2.1",
        proof: Proof::Test(
            "popup::settings::tests::every_presentation_key_applies_at_the_next_opening",
        ),
    },
    KeyEffect {
        key: "search-visibility",
        effect: Effect::NextOpening,
        owner: "TASK-3.2.1",
        proof: Proof::Test(
            "popup::settings::tests::every_presentation_key_applies_at_the_next_opening",
        ),
    },
    KeyEffect {
        key: "show-title",
        effect: Effect::NextOpening,
        owner: "TASK-3.2.1",
        proof: Proof::Test(
            "popup::settings::tests::every_presentation_key_applies_at_the_next_opening",
        ),
    },
    KeyEffect {
        key: "show-footer",
        effect: Effect::NextOpening,
        owner: "TASK-3.2.1",
        proof: Proof::Test(
            "popup::settings::tests::every_presentation_key_applies_at_the_next_opening",
        ),
    },
    KeyEffect {
        key: "show-application-icons",
        effect: Effect::NextOpening,
        owner: "TASK-3.2.1",
        proof: Proof::Test(
            "popup::settings::tests::every_presentation_key_applies_at_the_next_opening",
        ),
    },
    KeyEffect {
        key: "show-hex-color-swatch",
        effect: Effect::NextOpening,
        owner: "TASK-3.2.1",
        proof: Proof::Test(
            "popup::settings::tests::every_presentation_key_applies_at_the_next_opening",
        ),
    },
    KeyEffect {
        key: "ignore-events",
        effect: Effect::NextCapture,
        owner: "TASK-3.2.1",
        proof: Proof::Test(
            "capture_tests::every_ignore_and_shortcut_key_applies_at_the_next_capture",
        ),
    },
    KeyEffect {
        key: "ignore-only-next-event",
        effect: Effect::NextCapture,
        owner: "TASK-3.2.1",
        proof: Proof::Test("capture_tests::ignore_next_copy_from_the_menu_skips_one_copy"),
    },
    KeyEffect {
        key: "ignored-apps",
        effect: Effect::NextCapture,
        owner: "TASK-3.2.1",
        proof: Proof::Test(
            "capture_tests::every_ignore_and_shortcut_key_applies_at_the_next_capture",
        ),
    },
    KeyEffect {
        key: "ignore-all-apps-except-listed",
        effect: Effect::NextCapture,
        owner: "TASK-3.2.1",
        proof: Proof::Test(
            "capture_tests::every_ignore_and_shortcut_key_applies_at_the_next_capture",
        ),
    },
    KeyEffect {
        key: "ignored-types",
        effect: Effect::NextCapture,
        owner: "TASK-3.2.1",
        proof: Proof::Test(
            "capture_tests::every_ignore_and_shortcut_key_applies_at_the_next_capture",
        ),
    },
    KeyEffect {
        key: "ignore-regexp",
        effect: Effect::NextCapture,
        owner: "TASK-3.2.1",
        proof: Proof::Test(
            "capture_tests::live_settings_apply_at_the_next_capture_add_and_symbol_change",
        ),
    },
    KeyEffect {
        key: "clear-on-quit",
        effect: Effect::Immediate,
        owner: "TASK-3.2.1",
        proof: Proof::Test("application::quit_tests::clear_on_quit_clears_once_and_keeps_pins"),
    },
    KeyEffect {
        key: "clear-system-clipboard",
        effect: Effect::Immediate,
        owner: "TASK-3.2.1",
        proof: Proof::Test(
            "application::quit_tests::clear_on_quit_empties_the_clipboard_only_with_its_key",
        ),
    },
    KeyEffect {
        key: "suppress-clear-alert",
        effect: Effect::Immediate,
        owner: "TASK-3.2.1",
        proof: Proof::Reason(
            "read when Clear is confirmed (settings::suppress_clear_alert), never cached in the running app",
        ),
    },
    KeyEffect {
        key: "launch-at-login",
        effect: Effect::Immediate,
        owner: "TASK-4.2.3",
        proof: Proof::Test(
            "autostart::tests::launch_at_login_applies_at_start_and_on_every_change",
        ),
    },
    KeyEffect {
        key: "notifications",
        effect: Effect::Immediate,
        owner: "TASK-3.2.1",
        proof: Proof::Test(
            "capture_tests::the_copied_notification_follows_its_gate_and_is_withdrawn",
        ),
    },
    KeyEffect {
        key: "cli-paste",
        effect: Effect::Immediate,
        owner: "TASK-3.3.5 control",
        proof: Proof::Test(
            "application::forward_tests::a_toggle_popup_opening_pastes_only_with_cli_paste_on",
        ),
    },
    KeyEffect {
        key: "pin-shortcut",
        effect: Effect::Immediate,
        owner: "TASK-3.2.1",
        proof: Proof::Test(
            "capture_tests::live_settings_apply_at_the_next_capture_add_and_symbol_change",
        ),
    },
    KeyEffect {
        key: "delete-shortcut",
        effect: Effect::Immediate,
        owner: "TASK-3.2.1",
        proof: Proof::Test(
            "capture_tests::every_ignore_and_shortcut_key_applies_at_the_next_capture",
        ),
    },
    KeyEffect {
        key: "toggle-preview-shortcut",
        effect: Effect::Immediate,
        owner: "TASK-3.2.1",
        proof: Proof::Test(
            "capture_tests::every_ignore_and_shortcut_key_applies_at_the_next_capture",
        ),
    },
    KeyEffect {
        key: "paste-key-overrides",
        effect: Effect::NextOpening,
        owner: "TASK-3.2.1",
        proof: Proof::Test(
            "popup::settings::tests::every_presentation_key_applies_at_the_next_opening",
        ),
    },
    KeyEffect {
        key: "welcome-shown",
        effect: Effect::Deferred("TASK-3.2.2"),
        owner: "TASK-3.2.2",
        proof: Proof::Test("popup::ui_tests::popup_ui_full_suite"),
    },
];

#[allow(dead_code)] // see Effect
pub fn effect_for(key: &str) -> Option<&'static KeyEffect> {
    KEY_EFFECTS.iter().find(|row| row.key == key)
}

#[cfg(any(debug_assertions, test))]
pub fn schema() -> gio::SettingsSchema {
    let dir = env!("COPPY_SCHEMA_DIR");
    let source = gio::SettingsSchemaSource::from_directory(
        dir,
        gio::SettingsSchemaSource::default().as_ref(),
        false,
    )
    .unwrap_or_else(|err| panic!("failed to load GSettings schema source from {dir}: {err}"));
    source
        .lookup(SCHEMA_ID, false)
        .unwrap_or_else(|| panic!("schema {SCHEMA_ID} not found in {dir}"))
}

/// The CLI's checked read (TASK-3.1.3): `gio::Settings::new` aborts when the schema is absent, so
/// the schema is looked up first and `None` means "not suppressed".
pub fn suppress_clear_alert() -> Option<bool> {
    let source = settings_schema_source()?;
    let schema = source.lookup(SCHEMA_ID, false)?;
    let settings = gio::Settings::new_full(&schema, None::<&gio::SettingsBackend>, None);
    Some(settings.boolean("suppress-clear-alert"))
}

/// The CLI's read of `cli-paste` (ADR-017), checked like `suppress_clear_alert`; a schema without
/// the key reads as "off".
pub fn cli_paste() -> Option<bool> {
    let source = settings_schema_source()?;
    let schema = source.lookup(SCHEMA_ID, false)?;
    if !schema.has_key("cli-paste") {
        return None;
    }
    let settings = gio::Settings::new_full(&schema, None::<&gio::SettingsBackend>, None);
    Some(settings.boolean("cli-paste"))
}

fn settings_schema_source() -> Option<gio::SettingsSchemaSource> {
    #[cfg(debug_assertions)]
    {
        gio::SettingsSchemaSource::from_directory(
            env!("COPPY_SCHEMA_DIR"),
            gio::SettingsSchemaSource::default().as_ref(),
            false,
        )
        .ok()
    }
    #[cfg(not(debug_assertions))]
    {
        gio::SettingsSchemaSource::default()
    }
}

pub fn settings() -> gio::Settings {
    #[cfg(debug_assertions)]
    {
        let schema = schema();
        gio::Settings::new_full(&schema, None::<&gio::SettingsBackend>, None)
    }
    #[cfg(not(debug_assertions))]
    {
        gio::Settings::new(SCHEMA_ID)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]

    use gtk4::gio;
    use gtk4::gio::prelude::SettingsExt;
    use gtk4::glib::Variant;
    use gtk4::glib::prelude::ToVariant;

    use super::{Effect, KEY_EFFECTS, Proof, effect_for, schema};

    const EXPECTED_KEYS: &[&str] = &[
        "clear-on-quit",
        "clear-system-clipboard",
        "cli-paste",
        "color-scheme",
        "delete-shortcut",
        "enabled-types",
        "highlight-match",
        "history-max-megabytes",
        "history-size",
        "ignore-all-apps-except-listed",
        "ignore-events",
        "ignore-only-next-event",
        "ignore-regexp",
        "ignored-apps",
        "ignored-types",
        "image-max-height",
        "launch-at-login",
        "menu-icon",
        "notifications",
        "open-preview-automatically",
        "paste-by-default",
        "paste-key-overrides",
        "pin-shortcut",
        "pin-to",
        "popup-position",
        "popup-screen",
        "preview-delay",
        "preview-width",
        "remove-formatting-by-default",
        "search-mode",
        "search-visibility",
        "show-application-icons",
        "show-footer",
        "show-hex-color-swatch",
        "show-in-panel",
        "show-recent-copy-in-panel",
        "show-search",
        "show-special-symbols",
        "show-title",
        "sort-by",
        "suppress-clear-alert",
        "toggle-preview-shortcut",
        "welcome-shown",
        "window-position",
        "window-size",
    ];

    /// Every key → its default as GVariant text, from PROJECT-PLAN §4.4 (TASK-1.2.1, the M0
    /// review carry-over; C-017, TASK-2.1.5). A row is never edited to match the schema file: a
    /// mismatch is a spec conflict to report.
    const EXPECTED_DEFAULTS: &[(&str, &str)] = &[
        ("history-size", "200"),
        ("history-max-megabytes", "1024"),
        ("sort-by", "'last-copied-at'"),
        ("enabled-types", "['text', 'images', 'files']"),
        ("search-mode", "'exact'"),
        ("paste-by-default", "false"),
        ("remove-formatting-by-default", "false"),
        ("popup-position", "'cursor'"),
        ("popup-screen", "0"),
        ("window-size", "(450, 800)"),
        ("window-position", "(0.5, 0.8)"),
        ("pin-to", "'top'"),
        ("image-max-height", "40"),
        ("open-preview-automatically", "true"),
        ("preview-delay", "1500"),
        ("preview-width", "400"),
        ("color-scheme", "'system'"),
        ("highlight-match", "'bold'"),
        ("show-special-symbols", "true"),
        ("show-in-panel", "true"),
        ("menu-icon", "'coppy'"),
        ("show-recent-copy-in-panel", "false"),
        ("show-search", "true"),
        ("search-visibility", "'always'"),
        ("show-title", "true"),
        ("show-footer", "true"),
        ("show-application-icons", "false"),
        ("show-hex-color-swatch", "true"),
        ("ignore-events", "false"),
        ("ignore-only-next-event", "false"),
        ("ignored-apps", "@as []"),
        ("ignore-all-apps-except-listed", "false"),
        ("ignored-types", "@as []"),
        ("ignore-regexp", "@as []"),
        ("clear-on-quit", "false"),
        ("clear-system-clipboard", "false"),
        ("suppress-clear-alert", "false"),
        ("launch-at-login", "true"),
        ("notifications", "false"),
        ("pin-shortcut", "'<Alt>p'"),
        ("delete-shortcut", "'<Alt>BackSpace'"),
        ("toggle-preview-shortcut", "'<Control>space'"),
        ("paste-key-overrides", "@a{ss} {}"),
        ("cli-paste", "false"),
        ("welcome-shown", "false"),
    ];

    fn memory_settings() -> (gio::SettingsSchema, gio::Settings) {
        let schema = schema();
        let backend = gio::memory_settings_backend_new();
        let settings = gio::Settings::new_full(&schema, Some(&backend), None);
        (schema, settings)
    }

    #[test]
    fn the_key_effect_table_covers_the_schema_exactly() {
        let (schema, _) = memory_settings();
        let mut keys: Vec<String> = schema.list_keys().into_iter().map(Into::into).collect();
        keys.sort();
        let mut table: Vec<&str> = KEY_EFFECTS.iter().map(|row| row.key).collect();
        table.sort_unstable();
        assert_eq!(
            table, keys,
            "the key → effect table drifted from the schema"
        );
        assert_eq!(
            table.len(),
            table.iter().collect::<std::collections::HashSet<_>>().len(),
            "a key appears twice in the effect table"
        );
        for row in KEY_EFFECTS {
            assert_eq!(
                effect_for(row.key).map(|found| found.effect),
                Some(row.effect)
            );
            assert!(
                !matches!(row.effect, Effect::Deferred(_)) || row.owner != "TASK-3.2.1",
                "{} is deferred without an owner",
                row.key
            );
        }
    }

    /// TASK-3.2.1-R1: the gate asks that every schema key names the test that proves it applies
    /// while running, or the reason it needs none.
    #[test]
    fn every_key_names_a_test_or_a_reason() {
        for row in KEY_EFFECTS {
            match row.proof {
                Proof::Test(name) => assert!(!name.is_empty(), "{} names an empty test", row.key),
                Proof::Reason(reason) => assert!(
                    reason.len() > 20,
                    "{} has a reason that names nothing: {reason:?}",
                    row.key
                ),
            }
        }
    }

    /// The named tests must exist: the binary lists itself, so a renamed or deleted test cannot
    /// leave the table pointing at nothing.
    #[test]
    fn every_named_test_in_the_key_table_exists() {
        let output = std::process::Command::new(std::env::current_exe().expect("the test binary"))
            .arg("--list")
            .output()
            .expect("list the test binary's tests");
        let listing = String::from_utf8_lossy(&output.stdout).to_string();
        for row in KEY_EFFECTS {
            if let Proof::Test(name) = row.proof {
                assert!(
                    listing.contains(&format!("{name}: test")),
                    "{} names a test that does not exist: {name}",
                    row.key
                );
            }
        }
    }

    #[test]
    fn schema_has_exact_45_keys_and_defaults() {
        let (schema, settings) = memory_settings();
        let mut keys: Vec<String> = schema.list_keys().into_iter().map(Into::into).collect();
        keys.sort();
        assert_eq!(keys.len(), 45);
        assert_eq!(keys, EXPECTED_KEYS);
        assert_eq!(EXPECTED_DEFAULTS.len(), 45);

        for &(key, text) in EXPECTED_DEFAULTS {
            let value_type = schema.key(key).value_type();
            let expected = Variant::parse(Some(&value_type), text)
                .unwrap_or_else(|error| panic!("default of {key} does not parse: {error}"));
            assert_eq!(settings.value(key), expected, "default changed for {key}");
        }

        let history_size_key = schema.key("history-size");
        assert!(history_size_key.range_check(&200i32.to_variant()));
        assert!(!history_size_key.range_check(&1000i32.to_variant()));

        let max_mb_key = schema.key("history-max-megabytes");
        assert!(max_mb_key.range_check(&64i32.to_variant()));
        assert!(max_mb_key.range_check(&1024i32.to_variant()));
        assert!(max_mb_key.range_check(&4096i32.to_variant()));
        assert!(!max_mb_key.range_check(&63i32.to_variant()));
        assert!(!max_mb_key.range_check(&4097i32.to_variant()));

        let (kind, choices) = schema
            .key("search-mode")
            .range()
            .get::<(String, gtk4::glib::Variant)>()
            .expect("range is (sv)");
        assert_eq!(kind, "enum");
        let choices = choices.as_variant().unwrap_or(choices);
        assert_eq!(
            choices.get::<Vec<String>>().expect("choices are as"),
            vec!["exact", "fuzzy", "regexp", "mixed"]
        );
    }
}
