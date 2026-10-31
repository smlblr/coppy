use std::collections::HashMap;

use coppy_core::search::SearchMode;
use coppy_desktop::popup::{PopupPosition, PresentRequest};
use gettextrs::gettext;
use gtk4::gio;
use gtk4::gio::prelude::SettingsExt;

/// How the search field is displayed in the popup (SCR-01).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SearchVisibility {
    #[default]
    Always,
    DuringSearch,
}

/// How matched search terms are highlighted in the row title (SCR-01, DESIGN-COMPONENTS).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HighlightMatch {
    #[default]
    Bold,
    Italic,
    Underline,
    Color,
}

/// An immutable snapshot of settings used when opening the popup.
#[derive(Debug, Clone, PartialEq)]
pub struct PopupSettings {
    pub show_title: bool,
    pub show_search: bool,
    pub search_visibility: SearchVisibility,
    pub show_footer: bool,
    pub show_application_icons: bool,
    pub show_hex_color_swatch: bool,
    pub highlight_match: HighlightMatch,
    pub image_max_height: u32,
    pub search_mode: SearchMode,
    pub window_size: (i32, i32),
    pub present_request: PresentRequest,
    pub paste_by_default: bool,
    pub remove_formatting_by_default: bool,
    pub paste_key_overrides: HashMap<String, String>,
    pub open_preview_automatically: bool,
    pub preview_delay: u32,
    pub preview_width: i32,
    pub show_special_symbols: bool,
    pub pin_alphabet: Vec<char>,
    pub image_label: String,
    pub suppress_clear_alert: bool,
    pub clear_system_clipboard: bool,
}

impl Default for PopupSettings {
    fn default() -> Self {
        Self {
            show_title: true,
            show_search: true,
            search_visibility: SearchVisibility::Always,
            show_footer: true,
            show_application_icons: true,
            show_hex_color_swatch: true,
            highlight_match: HighlightMatch::Bold,
            image_max_height: 40,
            search_mode: SearchMode::Exact,
            window_size: (450, 800),
            present_request: PresentRequest {
                position: PopupPosition::Cursor,
                screen: 0,
                rel: (0.0, 0.0),
                anchor: (0, 0),
            },
            paste_by_default: false,
            remove_formatting_by_default: false,
            paste_key_overrides: HashMap::new(),
            open_preview_automatically: true,
            preview_delay: 1500,
            preview_width: 400,
            show_special_symbols: true,
            pin_alphabet: ('a'..='z').chain('0'..='9').collect(),
            image_label: "image".to_string(),
            suppress_clear_alert: false,
            clear_system_clipboard: false,
        }
    }
}

/// Pure conversion from GSettings values to a [`PresentRequest`] (TASK-2.3.2).
pub fn build_present_request(
    position_str: &str,
    screen_val: i32,
    rel_pos: (f64, f64),
    anchor: (i32, i32),
) -> PresentRequest {
    let position = match position_str {
        "panel-icon" => PopupPosition::PanelIcon,
        "window" => PopupPosition::Window,
        "center" => PopupPosition::Center,
        "last-position" => PopupPosition::LastPosition,
        _ => PopupPosition::Cursor,
    };

    let screen = if screen_val < 0 { 0 } else { screen_val as u32 };

    let rel = (
        if rel_pos.0.is_finite() {
            rel_pos.0.clamp(0.0, 1.0)
        } else {
            0.5
        },
        if rel_pos.1.is_finite() {
            rel_pos.1.clamp(0.0, 1.0)
        } else {
            0.8
        },
    );

    PresentRequest {
        position,
        anchor,
        screen,
        rel,
    }
}

impl PopupSettings {
    /// Reads current settings from GSettings.
    pub fn from_settings(settings: &gio::Settings) -> Self {
        let show_title = settings.boolean("show-title");
        let show_search = settings.boolean("show-search");
        let search_vis_str = settings.string("search-visibility");
        let search_visibility = match search_vis_str.as_str() {
            "during-search" => SearchVisibility::DuringSearch,
            _ => SearchVisibility::Always,
        };
        let show_footer = settings.boolean("show-footer");
        let show_application_icons = settings.boolean("show-application-icons");
        let show_hex_color_swatch = settings.boolean("show-hex-color-swatch");

        let highlight_str = settings.string("highlight-match");
        let highlight_match = match highlight_str.as_str() {
            "italic" => HighlightMatch::Italic,
            "underline" => HighlightMatch::Underline,
            "color" => HighlightMatch::Color,
            _ => HighlightMatch::Bold,
        };

        let raw_max_height = settings.int("image-max-height");
        let image_max_height = (raw_max_height as u32).clamp(1, 200);

        let search_mode_str = settings.string("search-mode");
        let search_mode = match search_mode_str.as_str() {
            "fuzzy" => SearchMode::Fuzzy,
            "regexp" => SearchMode::Regexp,
            "mixed" => SearchMode::Mixed,
            _ => SearchMode::Exact,
        };

        let size_v = settings.value("window-size");
        let window_size = size_v
            .get::<(i32, i32)>()
            .map(|(w, h)| (w.max(200), h.max(100)))
            .unwrap_or((450, 800));

        let pos_str = settings.string("popup-position");
        let screen_val = settings.int("popup-screen");
        let win_pos_v = settings.value("window-position");
        let rel_pos = win_pos_v.get::<(f64, f64)>().unwrap_or((0.5, 0.8));

        let present_request = build_present_request(pos_str.as_str(), screen_val, rel_pos, (0, 0));

        let paste_by_default = settings.boolean("paste-by-default");
        let remove_formatting_by_default = settings.boolean("remove-formatting-by-default");
        let paste_key_overrides = {
            let mut map = HashMap::new();
            let val = settings.value("paste-key-overrides");
            for i in 0..val.n_children() {
                let entry = val.child_value(i);
                if entry.n_children() >= 2 {
                    if let (Some(k), Some(v)) = (
                        entry.child_value(0).get::<String>(),
                        entry.child_value(1).get::<String>(),
                    ) {
                        map.insert(k, v);
                    }
                }
            }
            map
        };

        let open_preview_automatically = settings.boolean("open-preview-automatically");
        let raw_delay = settings.int("preview-delay");
        let preview_delay = (raw_delay as u32).clamp(200, 100_000);
        let raw_preview_width = settings.int("preview-width");
        let preview_width = raw_preview_width.clamp(200, 4096);

        let show_special_symbols = settings.boolean("show-special-symbols");
        let pin_key = settings.string("pin-shortcut");
        let del_key = settings.string("delete-shortcut");
        let prev_key = settings.string("toggle-preview-shortcut");
        let pin_alphabet = coppy_core::order::pin_alphabet(&[
            pin_key.as_str(),
            del_key.as_str(),
            prev_key.as_str(),
        ]);
        let image_label = gettext("image");
        let suppress_clear_alert = settings.boolean("suppress-clear-alert");
        let clear_system_clipboard = settings.boolean("clear-system-clipboard");

        Self {
            show_title,
            show_search,
            search_visibility,
            show_footer,
            show_application_icons,
            show_hex_color_swatch,
            highlight_match,
            image_max_height,
            search_mode,
            window_size,
            present_request,
            paste_by_default,
            remove_formatting_by_default,
            paste_key_overrides,
            open_preview_automatically,
            preview_delay,
            preview_width,
            show_special_symbols,
            pin_alphabet,
            image_label,
            suppress_clear_alert,
            clear_system_clipboard,
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use gtk4::glib::prelude::ToVariant;

    /// TASK-3.2.1-R1: every key `from_settings` reads applies at the next opening — the same
    /// `Settings` object is changed and read again, exactly as a Preferences row would.
    #[test]
    fn every_presentation_key_applies_at_the_next_opening() {
        let schema = crate::settings::schema();
        let backend = gio::memory_settings_backend_new();
        let settings = gio::Settings::new_full(&schema, Some(&backend), None::<&str>);

        settings.set_boolean("show-title", false).unwrap();
        settings.set_boolean("show-search", false).unwrap();
        settings
            .set_string("search-visibility", "during-search")
            .unwrap();
        settings.set_boolean("show-footer", false).unwrap();
        settings
            .set_boolean("show-application-icons", true)
            .unwrap();
        settings
            .set_boolean("show-hex-color-swatch", false)
            .unwrap();
        settings.set_string("highlight-match", "underline").unwrap();
        settings.set_int("image-max-height", 77).unwrap();
        settings.set_string("search-mode", "fuzzy").unwrap();
        settings.set_string("popup-position", "center").unwrap();
        settings.set_int("popup-screen", 2).unwrap();
        settings
            .set_value("window-size", &(640i32, 900i32).to_variant())
            .unwrap();
        settings
            .set_value("window-position", &(0.25f64, 0.4f64).to_variant())
            .unwrap();
        settings.set_string("pin-to", "bottom").unwrap();
        settings
            .set_boolean("open-preview-automatically", false)
            .unwrap();
        settings.set_int("preview-delay", 2500).unwrap();
        settings.set_int("preview-width", 320).unwrap();
        settings.set_boolean("paste-by-default", true).unwrap();
        settings
            .set_boolean("remove-formatting-by-default", true)
            .unwrap();
        let mut overrides = std::collections::HashMap::new();
        overrides.insert("org.example.App".to_string(), "ctrl-shift-v".to_string());
        settings
            .set_value("paste-key-overrides", &overrides.to_variant())
            .unwrap();
        settings.set_boolean("suppress-clear-alert", true).unwrap();
        settings
            .set_boolean("clear-system-clipboard", true)
            .unwrap();

        let read = PopupSettings::from_settings(&settings);
        assert!(!read.show_title);
        assert!(!read.show_search);
        assert_eq!(read.search_visibility, SearchVisibility::DuringSearch);
        assert!(!read.show_footer);
        assert!(read.show_application_icons);
        assert!(!read.show_hex_color_swatch);
        assert_eq!(read.highlight_match, HighlightMatch::Underline);
        assert_eq!(read.image_max_height, 77);
        assert_eq!(read.search_mode, SearchMode::Fuzzy);
        assert_eq!(read.present_request.position, PopupPosition::Center);
        assert_eq!(read.present_request.screen, 2);
        assert_eq!(read.window_size, (640, 900));
        assert_eq!(read.present_request.rel, (0.25, 0.4));
        assert_eq!(
            read.paste_key_overrides
                .get("org.example.App")
                .map(String::as_str),
            Some("ctrl-shift-v")
        );
        assert!(!read.open_preview_automatically);
        assert_eq!(read.preview_delay, 2500);
        assert_eq!(read.preview_width, 320);
        assert!(read.paste_by_default);
        assert!(read.remove_formatting_by_default);
        assert!(read.suppress_clear_alert);
        assert!(read.clear_system_clipboard);
    }

    /// DR-36: `preview-width` has a range in the schema, so a value no window can hold is refused
    /// on write instead of being floored only when read.
    #[test]
    fn preview_width_has_a_range() {
        let schema = crate::settings::schema();
        let backend = gio::memory_settings_backend_new();
        let settings = gio::Settings::new_full(&schema, Some(&backend), None::<&str>);
        assert!(settings.set_int("preview-width", 199).is_err());
        assert!(settings.set_int("preview-width", 4097).is_err());
        assert!(settings.set_int("preview-width", 4096).is_ok());
        assert_eq!(PopupSettings::from_settings(&settings).preview_width, 4096);
    }

    #[test]
    fn test_present_request_five_positions() {
        let req = build_present_request("cursor", 0, (0.5, 0.8), (0, 0));
        assert_eq!(req.position, PopupPosition::Cursor);

        let req = build_present_request("panel-icon", 0, (0.5, 0.8), (10, 20));
        assert_eq!(req.position, PopupPosition::PanelIcon);
        assert_eq!(req.anchor, (10, 20));

        let req = build_present_request("window", 0, (0.5, 0.8), (0, 0));
        assert_eq!(req.position, PopupPosition::Window);

        let req = build_present_request("center", 1, (0.5, 0.8), (0, 0));
        assert_eq!(req.position, PopupPosition::Center);
        assert_eq!(req.screen, 1);

        let req = build_present_request("last-position", 2, (0.2, 0.7), (0, 0));
        assert_eq!(req.position, PopupPosition::LastPosition);
        assert_eq!(req.screen, 2);
        assert_eq!(req.rel, (0.2, 0.7));

        // Invalid falls back to Cursor
        let req = build_present_request("unknown", 0, (0.5, 0.8), (0, 0));
        assert_eq!(req.position, PopupPosition::Cursor);
    }

    #[test]
    fn test_popup_screen_negative_maps_to_zero() {
        let req = build_present_request("cursor", -1, (0.5, 0.8), (0, 0));
        assert_eq!(req.screen, 0);

        let req = build_present_request("cursor", -99, (0.5, 0.8), (0, 0));
        assert_eq!(req.screen, 0);

        let req = build_present_request("cursor", 3, (0.5, 0.8), (0, 0));
        assert_eq!(req.screen, 3);
    }

    #[test]
    fn test_window_position_passed_through() {
        let req = build_present_request("last-position", 0, (0.123, 0.456), (0, 0));
        assert_eq!(req.rel, (0.123, 0.456));

        // Clamping non-finite or out-of-range
        let req = build_present_request("last-position", 0, (-0.5, 1.5), (0, 0));
        assert_eq!(req.rel, (0.0, 1.0));

        let req = build_present_request("last-position", 0, (f64::NAN, f64::INFINITY), (0, 0));
        assert_eq!(req.rel, (0.5, 0.8));
    }
}
