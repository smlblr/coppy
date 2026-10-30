//! The schema walk: every key of `io.github.smlblr.Coppy` has a control on some page, or is one
//! of the keys whose control lives elsewhere (TASK-3.3.1).

use std::collections::BTreeSet;

use super::PAGE_KEYS;

/// Keys without a Preferences row, each with where its control is.
const EXCEPTIONS: &[&str] = &[
    // Read at each opening; the popup's size is not edited in a pane.
    "window-size",
    // Appearance's *Reset position* button writes it back to its default.
    "window-position",
    // The panel menu's *Ignore next copy* sets and clears it.
    "ignore-only-next-event",
    // Set when Welcome is presented (C-040).
    "welcome-shown",
    // Set only by SCR-04's "Don't ask again", as in Maccy (C-042).
    "suppress-clear-alert",
    // Dragging the preview's edge writes it (C-042, TASK-2.3.4-R4).
    "preview-width",
];

/// Keys whose pane has not been built yet; each pane's task removes its own, and it is empty
/// after TASK-3.3.5.
const PENDING: &[&str] = &[
    // Storage (TASK-3.3.2)
    "enabled-types",
    "history-size",
    "history-max-megabytes",
    "sort-by",
    // Appearance (TASK-3.3.3)
    "popup-position",
    "popup-screen",
    "pin-to",
    "image-max-height",
    "open-preview-automatically",
    "preview-delay",
    "highlight-match",
    "show-special-symbols",
    "show-in-panel",
    "menu-icon",
    "show-recent-copy-in-panel",
    "show-search",
    "search-visibility",
    "show-title",
    "show-application-icons",
    "show-hex-color-swatch",
    "show-footer",
    // Ignore (TASK-3.3.4)
    "ignored-apps",
    "ignore-all-apps-except-listed",
    "ignored-types",
    "ignore-regexp",
    // Advanced (TASK-3.3.5)
    "ignore-events",
    "clear-on-quit",
    "clear-system-clipboard",
    "cli-paste",
    "paste-key-overrides",
];

#[test]
fn every_schema_key_has_exactly_one_home() {
    let schema = crate::settings::schema();
    let keys: BTreeSet<String> = schema.list_keys().iter().map(ToString::to_string).collect();
    let mut homes: Vec<(&str, String)> = Vec::new();
    for (page, page_keys) in PAGE_KEYS {
        homes.extend(
            page_keys
                .iter()
                .map(|key| (*key, format!("the {page} page"))),
        );
    }
    homes.extend(
        EXCEPTIONS
            .iter()
            .map(|key| (*key, "EXCEPTIONS".to_string())),
    );
    homes.extend(PENDING.iter().map(|key| (*key, "PENDING".to_string())));

    for (key, home) in &homes {
        assert!(keys.contains(*key), "{key} ({home}) is not a schema key");
    }
    for key in &keys {
        let found: Vec<&String> = homes
            .iter()
            .filter(|(candidate, _)| candidate == key)
            .map(|(_, home)| home)
            .collect();
        assert_eq!(
            found.len(),
            1,
            "{key} must be in exactly one place, found in {found:?}"
        );
    }
}
