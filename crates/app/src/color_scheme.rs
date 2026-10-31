//! The `color-scheme` key: light, dark, or whatever the desktop says (TASK-3.3.1-R2).

use gtk4::gio;
use gtk4::prelude::*;
use libadwaita as adw;

pub const VALUES: [&str; 3] = ["system", "light", "dark"];

/// An unknown value reads as "follow the system", the key's default.
pub fn scheme_for(value: &str) -> adw::ColorScheme {
    match value {
        "light" => adw::ColorScheme::ForceLight,
        "dark" => adw::ColorScheme::ForceDark,
        _ => adw::ColorScheme::Default,
    }
}

/// Applies the stored scheme now and on every change of the key.
pub fn follow(settings: &gio::Settings) {
    let apply = |settings: &gio::Settings| {
        adw::StyleManager::default().set_color_scheme(scheme_for(&settings.string("color-scheme")));
    };
    apply(settings);
    settings.connect_changed(Some("color-scheme"), move |settings, _| apply(settings));
}

#[cfg(test)]
mod tests {
    use super::{VALUES, scheme_for};
    use libadwaita as adw;

    #[test]
    fn each_value_maps_to_its_scheme_and_an_unknown_one_follows_the_system() {
        assert_eq!(scheme_for("system"), adw::ColorScheme::Default);
        assert_eq!(scheme_for("light"), adw::ColorScheme::ForceLight);
        assert_eq!(scheme_for("dark"), adw::ColorScheme::ForceDark);
        assert_eq!(scheme_for("sepia"), adw::ColorScheme::Default);
        assert_eq!(VALUES.len(), 3);
    }
}
