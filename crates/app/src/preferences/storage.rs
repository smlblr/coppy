//! The Storage page; its rows arrive with TASK-3.3.2.

use gettextrs::gettext;
use gtk4::gio;
use libadwaita as adw;

use super::Watch;

#[cfg(test)]
pub const KEYS: &[&str] = &[];

pub fn page(_settings: &gio::Settings, _watch: &Watch) -> adw::PreferencesPage {
    super::page_named("storage", &gettext("Storage"), "drive-harddisk-symbolic")
}
