use gtk4::gio;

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

#[allow(dead_code)]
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

    use std::collections::HashMap;

    use gtk4::gio;
    use gtk4::gio::prelude::{SettingsExt, SettingsExtManual};
    use gtk4::glib::prelude::ToVariant;

    use super::schema;

    const EXPECTED_KEYS: &[&str] = &[
        "clear-on-quit",
        "clear-system-clipboard",
        "delete-shortcut",
        "enabled-types",
        "highlight-match",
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

    fn memory_settings() -> (gio::SettingsSchema, gio::Settings) {
        let schema = schema();
        let backend = gio::memory_settings_backend_new();
        let settings = gio::Settings::new_full(&schema, Some(&backend), None);
        (schema, settings)
    }

    #[test]
    fn schema_has_exact_41_keys_and_defaults() {
        let (schema, settings) = memory_settings();
        let mut keys: Vec<String> = schema.list_keys().into_iter().map(Into::into).collect();
        keys.sort();
        assert_eq!(keys.len(), 41);
        assert_eq!(keys, EXPECTED_KEYS);

        assert_eq!(settings.int("history-size"), 200);
        assert_eq!(settings.string("sort-by").as_str(), "last-copied-at");
        let enabled_types: Vec<String> = settings
            .strv("enabled-types")
            .into_iter()
            .map(Into::into)
            .collect();
        assert_eq!(enabled_types, vec!["text", "images", "files"]);
        assert_eq!(settings.get::<(i32, i32)>("window-size"), (450, 800));
        assert_eq!(settings.get::<(f64, f64)>("window-position"), (0.5, 0.8));
        assert!(settings.boolean("launch-at-login"));
        let overrides: HashMap<String, String> = settings.get("paste-key-overrides");
        assert!(overrides.is_empty());
        assert_eq!(
            settings.string("toggle-preview-shortcut").as_str(),
            "<Control>space"
        );

        let history_size_key = schema.key("history-size");
        assert!(history_size_key.range_check(&200i32.to_variant()));
        assert!(!history_size_key.range_check(&1000i32.to_variant()));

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
