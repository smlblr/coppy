use gtk4::gio;
use gtk4::gio::prelude::SettingsExt;

pub const SCHEMA_ID: &str = "io.github.smlblr.Linuxxy";

#[cfg(any(debug_assertions, test))]
pub fn schema() -> gio::SettingsSchema {
    let dir = env!("LINUXXY_SCHEMA_DIR");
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
            env!("LINUXXY_SCHEMA_DIR"),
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

    use super::schema;

    const EXPECTED_KEYS: &[&str] = &[
        "clear-on-quit",
        "clear-system-clipboard",
        "cli-paste",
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
        ("highlight-match", "'bold'"),
        ("show-special-symbols", "true"),
        ("show-in-panel", "true"),
        ("menu-icon", "'linuxxy'"),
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
    ];

    fn memory_settings() -> (gio::SettingsSchema, gio::Settings) {
        let schema = schema();
        let backend = gio::memory_settings_backend_new();
        let settings = gio::Settings::new_full(&schema, Some(&backend), None);
        (schema, settings)
    }

    #[test]
    fn schema_has_exact_43_keys_and_defaults() {
        let (schema, settings) = memory_settings();
        let mut keys: Vec<String> = schema.list_keys().into_iter().map(Into::into).collect();
        keys.sort();
        assert_eq!(keys.len(), 43);
        assert_eq!(keys, EXPECTED_KEYS);
        assert_eq!(EXPECTED_DEFAULTS.len(), 43);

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
