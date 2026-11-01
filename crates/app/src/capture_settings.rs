//! GSettings reader for capture and history snapshots (TASK-1.3.2; PROJECT-PLAN §4.4).

use std::cell::{Cell, RefCell};

use coppy_core::content::Group;
use coppy_core::order::{PinTo, SortBy};
use coppy_core::rules::{CaptureSettings, IgnoreRegexps, SettingsEffect};
use coppy_core::store::HistorySettings;
use gtk4::gio;
use gtk4::gio::prelude::{SettingsExt, SettingsExtManual};
use gtk4::glib::prelude::ObjectExt;

/// How long after an "ignore next copy" was used up the same copy's repeat events are ignored.
/// Electron apps (Claude Desktop) announce one copy twice, ~20 ms apart.
pub const IGNORE_BURST_US: i64 = 300_000;

/// Caches compiled regexps and snapshots GSettings for capture.
pub struct CaptureSettingsReader {
    settings: gio::Settings,
    cached_regexp: RefCell<(Vec<String>, IgnoreRegexps)>,
    ignore_burst_until: Cell<i64>,
}

impl CaptureSettingsReader {
    pub fn new(settings: gio::Settings) -> Self {
        Self {
            settings,
            cached_regexp: RefCell::new((Vec::new(), IgnoreRegexps::default())),
            ignore_burst_until: Cell::new(i64::MIN),
        }
    }

    /// Access the underlying [`gio::Settings`].
    #[allow(dead_code)]
    pub fn settings(&self) -> &gio::Settings {
        &self.settings
    }

    /// Builds [`HistorySettings`] from GSettings once at worker startup.
    /// Falls back to schema defaults and logs `warn!` if hand-edited dconf has unknown values.
    /// `COPPY_HISTORY_SIZE` (E2E and §14 runs, TASK-1.3.3/1.3.4) can only raise the GSettings
    /// cap, never lower it, so an environment file cannot trim a user's history (Phase-1.3
    /// security review, finding 5).
    pub fn read_history_settings(&self) -> HistorySettings {
        let configured = self.read_history_size_gsettings();
        let history_size = match Self::parse_history_size_override(
            std::env::var("COPPY_HISTORY_SIZE").ok().as_deref(),
        ) {
            Some(size) if size > configured => {
                tracing::warn!(
                    history_size = size,
                    "COPPY_HISTORY_SIZE raises history-size"
                );
                size
            }
            _ => configured,
        };

        let sort_by_str = self.settings.string("sort-by");
        let sort_by = match SortBy::from_setting(sort_by_str.as_str()) {
            Ok(s) => s,
            Err(_) => {
                tracing::warn!(
                    key = "sort-by",
                    val = ?sort_by_str,
                    "unknown sort-by in settings; falling back to last-copied-at"
                );
                SortBy::LastCopiedAt
            }
        };

        let pin_to_str = self.settings.string("pin-to");
        let pin_to = match PinTo::from_setting(pin_to_str.as_str()) {
            Ok(p) => p,
            Err(_) => {
                tracing::warn!(
                    key = "pin-to",
                    val = ?pin_to_str,
                    "unknown pin-to in settings; falling back to top"
                );
                PinTo::Top
            }
        };

        let max_bytes = self.read_max_bytes_gsettings();

        HistorySettings {
            history_size,
            max_bytes,
            sort_by,
            pin_to,
        }
    }

    /// Builds the active pin alphabet from shortcut keys (TASK-2.3.1; PROJECT-PLAN §5.5).
    pub fn read_pin_alphabet(&self) -> Vec<char> {
        let pin = self.settings.string("pin-shortcut");
        let del = self.settings.string("delete-shortcut");
        let prev = self.settings.string("toggle-preview-shortcut");
        coppy_core::order::pin_alphabet(&[pin.as_str(), del.as_str(), prev.as_str()])
    }

    fn read_history_size_gsettings(&self) -> u16 {
        let size_raw = self.settings.int("history-size");
        if size_raw <= 0 {
            tracing::warn!(
                key = "history-size",
                "invalid history-size <= 0; falling back to 200"
            );
            200
        } else {
            size_raw.min(u16::MAX as i32) as u16
        }
    }

    fn read_max_bytes_gsettings(&self) -> u64 {
        let mb_raw = self.settings.int("history-max-megabytes");
        if !(64..=4096).contains(&mb_raw) {
            tracing::warn!(
                key = "history-max-megabytes",
                val = mb_raw,
                "invalid history-max-megabytes outside 64..=4096; falling back to 1024"
            );
            1024 * 1_048_576
        } else {
            (mb_raw as u64 * 1_048_576).min(coppy_core::store::STORE_BYTES_CEILING)
        }
    }

    fn parse_history_size_override(val: Option<&str>) -> Option<u16> {
        match val {
            Some(s) => match s.parse::<u16>() {
                Ok(n) if n > 0 => Some(n),
                _ => None,
            },
            None => None,
        }
    }

    /// The snapshot for an event that arrived at `now_us` (`glib::monotonic_time`): as
    /// [`Self::snapshot_and_consume_ignore_next`], and the events that follow an used-up "ignore
    /// next copy" within [`IGNORE_BURST_US`] are skipped too, without touching any flag.
    pub fn snapshot_for_event(&self, now_us: i64) -> CaptureSettings {
        let mut snapshot = self.snapshot_and_consume_ignore_next();
        if snapshot.ignore_events && snapshot.ignore_only_next_event {
            self.ignore_burst_until.set(now_us + IGNORE_BURST_US);
        } else if !snapshot.ignore_events && now_us <= self.ignore_burst_until.get() {
            snapshot.ignore_events = true;
        }
        snapshot
    }

    /// Snapshots [`CaptureSettings`] from GSettings on the GTK main thread.
    ///
    /// If both `ignore-events` and `ignore-only-next-event` are set, this method clears both
    /// immediately via a delayed transaction so the next event does not inherit the "ignore next"
    /// flag before the worker returns `ClearIgnoreFlags` (TASK-1.3.2, PROJECT-PLAN §4.4).
    pub fn snapshot_and_consume_ignore_next(&self) -> CaptureSettings {
        let ignore_events = self.settings.boolean("ignore-events");
        let ignore_only_next_event = self.settings.boolean("ignore-only-next-event");

        if ignore_events && ignore_only_next_event {
            // `delay()` never ends, and `self.settings` is the app's shared object: delaying it
            // kept every later Preferences write in memory (TASK-1.3.2-R1).
            let transaction = same_settings(&self.settings);
            transaction.delay();
            let _ = transaction.set_boolean("ignore-only-next-event", false);
            let _ = transaction.set_boolean("ignore-events", false);
            transaction.apply();
        }

        let ignored_types: Vec<String> = self
            .settings
            .strv("ignored-types")
            .into_iter()
            .map(|s| s.to_string())
            .collect();

        let raw_enabled: Vec<String> = self
            .settings
            .strv("enabled-types")
            .into_iter()
            .map(|s| s.to_string())
            .collect();

        let mut enabled_types = Vec::new();
        for s in &raw_enabled {
            match Group::from_setting(s.as_str()) {
                Ok(group) => enabled_types.push(group),
                Err(_) => {
                    tracing::warn!(
                        key = "enabled-types",
                        val = ?s,
                        "unknown enabled-types group in settings; skipped"
                    );
                }
            }
        }
        // An empty list is the user's "keep nothing" (SCR-OVERVIEW's paused state), not a typo;
        // only a non-empty list that parsed to nothing (hand-edited dconf) falls back.
        if enabled_types.is_empty() && !raw_enabled.is_empty() {
            tracing::warn!(
                key = "enabled-types",
                "enabled-types contains no known group; falling back to defaults [text, images, files]"
            );
            enabled_types = vec![Group::Text, Group::Images, Group::Files];
        }

        let ignored_apps: Vec<String> = self
            .settings
            .strv("ignored-apps")
            .into_iter()
            .map(|s| s.to_string())
            .collect();

        let ignore_all_apps_except_listed = self.settings.boolean("ignore-all-apps-except-listed");
        let show_special_symbols = self.settings.boolean("show-special-symbols");

        let regex_patterns: Vec<String> = self
            .settings
            .strv("ignore-regexp")
            .into_iter()
            .map(|s| s.to_string())
            .collect();

        let ignore_regexp = self.get_or_compile_regexps(regex_patterns);
        let image_label = gettextrs::gettext("Image");

        CaptureSettings {
            ignore_events,
            ignore_only_next_event,
            ignored_types,
            enabled_types,
            ignored_apps,
            ignore_all_apps_except_listed,
            ignore_regexp,
            show_special_symbols,
            image_label,
        }
    }

    /// The worker's `ClearIgnoreFlags` is already applied: `snapshot_and_consume_ignore_next`
    /// cleared both keys when the event was forwarded. Writing them again here would undo an
    /// "ignore next" the user set in between (Phase-1.3 test review).
    pub fn apply_effect(&self, effect: SettingsEffect) {
        match effect {
            SettingsEffect::ClearIgnoreFlags => {}
        }
    }

    fn get_or_compile_regexps(&self, patterns: Vec<String>) -> IgnoreRegexps {
        let mut cache = self.cached_regexp.borrow_mut();
        if cache.0 == patterns {
            return cache.1.clone();
        }

        let (regexps, report) = IgnoreRegexps::compile(&patterns);
        for invalid in &report.invalid {
            tracing::warn!(
                key = "ignore-regexp",
                index = invalid.index,
                "invalid ignore-regexp pattern"
            );
        }
        cache.0 = patterns;
        cache.1 = regexps.clone();
        regexps
    }
}

/// A second object on `settings`' schema, backend and path; its writes reach the same store.
fn same_settings(settings: &gio::Settings) -> gio::Settings {
    let schema: gio::SettingsSchema = settings.property("settings-schema");
    let backend: gio::SettingsBackend = settings.property("backend");
    let path: String = settings.property("path");
    gio::Settings::new_full(&schema, Some(&backend), Some(&path))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use coppy_core::capture::{CaptureOutcome, ReadError, SelectionReader};
    use coppy_core::clock::SystemClock;
    use coppy_core::rules::{Selection, SelectionEvent, SkipReason};
    use coppy_core::store::History;
    use gtk4::gio;

    use crate::settings;

    fn memory_settings() -> gio::Settings {
        let schema = settings::schema();
        let backend = gio::memory_settings_backend_new();
        gio::Settings::new_full(&schema, Some(&backend), None)
    }

    #[test]
    fn history_settings_mappings_and_fallbacks() {
        let settings = memory_settings();
        let reader = CaptureSettingsReader::new(settings.clone());

        let default_hs = reader.read_history_settings();
        assert_eq!(default_hs.history_size, 200);
        assert_eq!(default_hs.max_bytes, 1024 * 1_048_576);
        assert_eq!(default_hs.sort_by, SortBy::LastCopiedAt);
        assert_eq!(default_hs.pin_to, PinTo::Top);

        settings.set_int("history-size", 75).unwrap();
        assert_eq!(reader.read_history_settings().history_size, 75);

        settings.set_int("history-max-megabytes", 512).unwrap();
        assert_eq!(reader.read_history_settings().max_bytes, 512 * 1_048_576);

        // A hand-edited dconf or raw variant bypasses schema choices/range.
        // If set_string enforces schema choices, set_value can be tested or fallback tested.
        let _ = settings.set_string("sort-by", "number-of-copies");
        assert_eq!(
            reader.read_history_settings().sort_by,
            SortBy::NumberOfCopies
        );

        if settings
            .set_string("sort-by", "unknown-garbage-sort")
            .is_ok()
        {
            assert_eq!(reader.read_history_settings().sort_by, SortBy::LastCopiedAt);
        }

        let _ = settings.set_string("pin-to", "bottom");
        assert_eq!(reader.read_history_settings().pin_to, PinTo::Bottom);

        if settings.set_string("pin-to", "invalid-garbage-pin").is_ok() {
            assert_eq!(reader.read_history_settings().pin_to, PinTo::Top);
        }
    }

    #[test]
    fn consuming_ignore_next_leaves_the_shared_settings_writing_through() {
        let schema = settings::schema();
        let backend = gio::memory_settings_backend_new();
        let settings = gio::Settings::new_full(&schema, Some(&backend), None);
        let other = gio::Settings::new_full(&schema, Some(&backend), None);
        let reader = CaptureSettingsReader::new(settings.clone());
        settings.set_boolean("ignore-events", true).unwrap();
        settings
            .set_boolean("ignore-only-next-event", true)
            .unwrap();
        let _ = reader.snapshot_and_consume_ignore_next();
        assert!(!other.boolean("ignore-events"));
        assert!(!other.boolean("ignore-only-next-event"));

        // Preferences writes through this same object (found live 2026-11-02, MC-64).
        settings.set_int("image-max-height", 66).unwrap();
        assert_eq!(other.int("image-max-height"), 66);
    }

    #[test]
    fn a_late_clear_effect_keeps_an_ignore_next_set_again() {
        let settings = memory_settings();
        let reader = CaptureSettingsReader::new(settings.clone());
        settings.set_boolean("ignore-events", true).unwrap();
        settings
            .set_boolean("ignore-only-next-event", true)
            .unwrap();
        let _ = reader.snapshot_and_consume_ignore_next();

        // The user asks to ignore the next copy again before the worker's effect arrives.
        settings.set_boolean("ignore-events", true).unwrap();
        settings
            .set_boolean("ignore-only-next-event", true)
            .unwrap();
        reader.apply_effect(SettingsEffect::ClearIgnoreFlags);
        assert!(settings.boolean("ignore-events"));
        assert!(settings.boolean("ignore-only-next-event"));
    }

    #[test]
    fn one_copy_that_raises_two_events_is_ignored_whole() {
        let settings = memory_settings();
        let reader = CaptureSettingsReader::new(settings.clone());
        settings.set_boolean("ignore-events", true).unwrap();
        settings
            .set_boolean("ignore-only-next-event", true)
            .unwrap();

        // Electron apps announce one copy twice, ~20 ms apart (the journal of 2026-10-31).
        let first = reader.snapshot_for_event(1_000_000);
        assert!(first.ignore_events && first.ignore_only_next_event);
        let second = reader.snapshot_for_event(1_020_000);
        assert!(
            second.ignore_events,
            "the same copy's second event was kept"
        );
        assert!(
            !second.ignore_only_next_event,
            "the repeat must not clear flags a later request set"
        );
        assert!(!settings.boolean("ignore-events"), "the pair stays cleared");

        // A copy a person makes afterwards is stored.
        let later = reader.snapshot_for_event(1_000_000 + IGNORE_BURST_US + 1);
        assert!(!later.ignore_events);
    }

    #[test]
    fn history_size_env_var_overrides_gsettings() {
        assert_eq!(
            CaptureSettingsReader::parse_history_size_override(Some("1500")),
            Some(1500)
        );
        assert_eq!(
            CaptureSettingsReader::parse_history_size_override(Some("0")),
            None
        );
        assert_eq!(
            CaptureSettingsReader::parse_history_size_override(Some("invalid")),
            None
        );
        assert_eq!(
            CaptureSettingsReader::parse_history_size_override(None),
            None
        );
    }

    #[test]
    fn capture_settings_mappings_for_all_keys() {
        let settings = memory_settings();
        let reader = CaptureSettingsReader::new(settings.clone());

        // Default snapshot
        let snap = reader.snapshot_and_consume_ignore_next();
        assert!(!snap.ignore_events);
        assert!(!snap.ignore_only_next_event);
        assert!(snap.ignored_types.is_empty());
        assert_eq!(
            snap.enabled_types,
            vec![Group::Text, Group::Images, Group::Files]
        );
        assert!(snap.ignored_apps.is_empty());
        assert!(!snap.ignore_all_apps_except_listed);
        assert!(snap.show_special_symbols);
        assert!(!snap.image_label.is_empty());

        // Change each key individually and assert the snapshot reflects it
        settings.set_boolean("ignore-events", true).unwrap();
        assert!(reader.snapshot_and_consume_ignore_next().ignore_events);
        settings.set_boolean("ignore-events", false).unwrap();

        settings
            .set_boolean("ignore-only-next-event", true)
            .unwrap();
        assert!(
            reader
                .snapshot_and_consume_ignore_next()
                .ignore_only_next_event
        );
        settings
            .set_boolean("ignore-only-next-event", false)
            .unwrap();

        settings.set_strv("ignored-types", ["image/png"]).unwrap();
        assert_eq!(
            reader.snapshot_and_consume_ignore_next().ignored_types,
            vec!["image/png".to_string()]
        );

        settings.set_strv("enabled-types", ["images"]).unwrap();
        assert_eq!(
            reader.snapshot_and_consume_ignore_next().enabled_types,
            vec![Group::Images]
        );

        // Empty means "keep nothing"; a non-empty list of unknown groups is a typo and falls back.
        settings
            .set_strv("enabled-types", Vec::<String>::new())
            .unwrap();
        assert!(
            reader
                .snapshot_and_consume_ignore_next()
                .enabled_types
                .is_empty(),
            "empty enabled-types must pause capture"
        );
        settings.set_strv("enabled-types", ["bogus-group"]).unwrap();
        assert_eq!(
            reader.snapshot_and_consume_ignore_next().enabled_types,
            vec![Group::Text, Group::Images, Group::Files]
        );

        settings
            .set_strv("ignored-apps", ["org.gnome.Terminal"])
            .unwrap();
        assert_eq!(
            reader.snapshot_and_consume_ignore_next().ignored_apps,
            vec!["org.gnome.Terminal".to_string()]
        );

        settings
            .set_boolean("ignore-all-apps-except-listed", true)
            .unwrap();
        assert!(
            reader
                .snapshot_and_consume_ignore_next()
                .ignore_all_apps_except_listed
        );

        settings.set_strv("ignore-regexp", ["^secret.*"]).unwrap();
        let snap_re = reader.snapshot_and_consume_ignore_next();
        assert!(snap_re.ignore_regexp.is_match("secret-pass"));
        assert!(!snap_re.ignore_regexp.is_match("public-info"));

        settings.set_boolean("show-special-symbols", false).unwrap();
        assert!(
            !reader
                .snapshot_and_consume_ignore_next()
                .show_special_symbols
        );
    }

    #[test]
    fn forwarding_ignore_only_next_event_clears_keys_so_second_copy_stored() {
        let settings = memory_settings();
        let reader = CaptureSettingsReader::new(settings.clone());

        settings.set_boolean("ignore-events", true).unwrap();
        settings
            .set_boolean("ignore-only-next-event", true)
            .unwrap();

        let temp = tempfile::tempdir().unwrap();
        let mut history =
            History::open(temp.path(), SystemClock, reader.read_history_settings()).unwrap();

        struct MockReader;
        impl SelectionReader for MockReader {
            fn read(&mut self, _serial: u64, _mime: &str) -> Result<Vec<u8>, ReadError> {
                Ok(b"payload".to_vec())
            }
        }

        // First event forwarded
        let snap1 = reader.snapshot_and_consume_ignore_next();
        assert!(snap1.ignore_events);
        assert!(snap1.ignore_only_next_event);

        // Immediate clearance check: GSettings must have false before second event is forwarded
        assert!(!settings.boolean("ignore-events"));
        assert!(!settings.boolean("ignore-only-next-event"));

        // Second event forwarded
        let snap2 = reader.snapshot_and_consume_ignore_next();
        assert!(!snap2.ignore_events);
        assert!(!snap2.ignore_only_next_event);

        let event1 = SelectionEvent {
            serial: 1,
            selection: Selection::Clipboard,
            mime_types: vec!["text/plain".to_string()],
            app_id: "test-app".to_string(),
            wm_class: "test-app".to_string(),
            from_coppy: false,
        };
        let (outcome1, effect1) = coppy_core::capture::on_selection_changed(
            &event1,
            &snap1,
            &mut MockReader,
            &mut history,
            &SystemClock,
        );
        assert!(matches!(
            outcome1,
            CaptureOutcome::Skipped(SkipReason::Paused)
        ));
        if let Some(effect) = effect1 {
            reader.apply_effect(effect);
        }

        let event2 = SelectionEvent {
            serial: 2,
            selection: Selection::Clipboard,
            mime_types: vec!["text/plain".to_string()],
            app_id: "test-app".to_string(),
            wm_class: "test-app".to_string(),
            from_coppy: false,
        };
        let (outcome2, _effect2) = coppy_core::capture::on_selection_changed(
            &event2,
            &snap2,
            &mut MockReader,
            &mut history,
            &SystemClock,
        );
        assert!(matches!(outcome2, CaptureOutcome::Stored { .. }));
        assert_eq!(history.store().load_items(false).unwrap().len(), 1);
    }
}
