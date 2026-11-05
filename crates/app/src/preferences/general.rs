//! SCR-06 General: startup, the four shortcut recorders, search mode, the two paste behaviours
//! with the modifier footnote, and notifications (PROJECT-PLAN §5.11).

use std::rc::Rc;

use gettextrs::{gettext, pgettext};
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;

use super::{Environment, Watch, choice_row, gettext_noop, maccy_label, page_named, switch_row};
use crate::shortcut_row::{OpenShortcut, ShortcutRow};
use crate::shortcuts;

#[cfg(test)]
pub const KEYS: &[&str] = &[
    "launch-at-login",
    "pin-shortcut",
    "delete-shortcut",
    "toggle-preview-shortcut",
    "search-mode",
    "paste-by-default",
    "remove-formatting-by-default",
    "notifications",
];

pub const SEARCH_MODES: [&str; 4] = ["exact", "fuzzy", "regexp", "mixed"];

/// Maccy's `Modifiers`, its three `%@` as `%s` (ADR-016): copy, copy and paste, copy with
/// formatting cleared and paste.
const MODIFIERS_MSGID: &str = gettext_noop(
    "Customize the behavior when selecting item:\n• Select with %s pressed to copy item.\n• Select with %s pressed to copy and paste item.\n• Select with %s pressed to copy, clear formatting, and paste item.",
);

/// The chords §5.7 gives each of the three actions, for both switches as Maccy's
/// `refreshModifiers` reads them (TASK-3.3.1-R12): copy, copy and paste, paste without formatting.
pub fn modifier_footnote(paste_by_default: bool, remove_formatting: bool) -> String {
    let chords = match (paste_by_default, remove_formatting) {
        (false, false) => ["Return", "Alt+Return", "Alt+Shift+Return"],
        (false, true) => ["Return", "Alt+Shift+Return", "Alt+Return"],
        (true, false) => ["Alt+Return", "Return", "Ctrl+Shift+Return"],
        (true, true) => ["Alt+Return", "Ctrl+Shift+Return", "Return"],
    };
    let template = gettext(MODIFIERS_MSGID); // i18n-dynamic: marked by `gettext_noop` above
    chords
        .iter()
        .fold(template, |text, chord| text.replacen("%s", chord, 1))
}

pub fn page(
    settings: &gio::Settings,
    environment: &Rc<Environment>,
    watch: &Watch,
) -> adw::PreferencesPage {
    let page = page_named(
        "general",
        &gettext("General"),
        "preferences-system-symbolic",
    );

    let startup = adw::PreferencesGroup::new();
    startup.add(&switch_row(
        settings,
        "launch-at-login",
        &gettext("Launch at login"),
        None,
    ));
    page.add(&startup);

    page.add(&shortcut_group(settings, environment, watch));

    let search = adw::PreferencesGroup::new();
    let labels = [
        gettext("Exact"),
        gettext("Fuzzy"),
        pgettext("Regex", "Regular expressions"),
        gettext("Mixed"),
    ];
    search.add(&choice_row(
        settings,
        watch,
        "search-mode",
        &maccy_label("Search:"),
        &labels,
        &SEARCH_MODES,
    ));
    page.add(&search);

    let paste = adw::PreferencesGroup::builder()
        .title(glib::markup_escape_text(&maccy_label("Behavior:")))
        .build();
    let describe = {
        let paste = paste.clone();
        move |settings: &gio::Settings| {
            let text = modifier_footnote(
                settings.boolean("paste-by-default"),
                settings.boolean("remove-formatting-by-default"),
            );
            paste.set_description(Some(&glib::markup_escape_text(&text)));
        }
    };
    describe(settings);
    for key in ["paste-by-default", "remove-formatting-by-default"] {
        let weak = paste.downgrade();
        watch.on(settings, key, move |settings| {
            if let Some(paste) = weak.upgrade() {
                let text = modifier_footnote(
                    settings.boolean("paste-by-default"),
                    settings.boolean("remove-formatting-by-default"),
                );
                paste.set_description(Some(&glib::markup_escape_text(&text)));
            }
        });
    }
    paste.add(&switch_row(
        settings,
        "paste-by-default",
        &gettext("Paste automatically"),
        None,
    ));
    paste.add(&switch_row(
        settings,
        "remove-formatting-by-default",
        &gettext("Paste without formatting"),
        None,
    ));
    page.add(&paste);

    let notifications = adw::PreferencesGroup::new();
    notifications.add(&switch_row(
        settings,
        "notifications",
        &gettext("Notifications"),
        Some(&gettext("Show a notification when something is copied")),
    ));
    page.add(&notifications);
    page
}

/// The in-popup recorders: (key, Maccy's label, default, Maccy's tooltip with Linux's chord).
const RECORDERS: [(&str, &str, &str, &str); 3] = [
    (
        "pin-shortcut",
        gettext_noop("Pin:"),
        "<Alt>p",
        gettext_noop("Shortcut key to pin history item.\nDefault: Alt+P."),
    ),
    (
        "delete-shortcut",
        gettext_noop("Delete:"),
        "<Alt>BackSpace",
        gettext_noop("Shortcut key to delete history item.\nDefault: Alt+Backspace."),
    ),
    (
        "toggle-preview-shortcut",
        gettext_noop("Preview:"),
        "<Control>space",
        gettext_noop("Show preview with additional information.\nDefault: Ctrl+Space."),
    ),
];

fn shortcut_group(
    settings: &gio::Settings,
    environment: &Rc<Environment>,
    watch: &Watch,
) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::new();

    let open = OpenShortcut::new(
        ShortcutRow::with_title(&maccy_label("Open:"), "<Alt>v", "<Alt>v"),
        environment.shortcuts.clone(),
        gettext("The GNOME extension is not installed"),
        true,
    );
    open.row().widget().set_tooltip_text(Some(&gettext(
        "Global shortcut key to open application.\nA repeated press of the main key while holding modifiers will select the next item in the list. In this mode, releasing modifier keys will confirm selection and close the popup.\nDefault: Alt+V.",
    )));
    open.write_recordings();
    open.rescan();
    group.add(open.row().widget());
    group.add(open.offer());
    {
        let open = open.clone();
        watch.defer(move || open.row().clear_recorded());
    }

    for (key, msgid, default, tooltip) in RECORDERS {
        let row = ShortcutRow::with_title(&maccy_label(msgid), default, &settings.string(key)); // i18n-dynamic: `gettext_noop` in RECORDERS
        row.widget().set_tooltip_text(Some(&gettext(tooltip))); // i18n-dynamic: `gettext_noop` in RECORDERS
        {
            let settings = settings.clone();
            row.connect_recorded_in(Rc::new(move |row, accelerator| {
                let others: Vec<(String, String)> = RECORDERS
                    .iter()
                    .filter(|(other, ..)| *other != key)
                    .map(|(other, msgid, ..)| (maccy_label(msgid), settings.string(other).into())) // i18n-dynamic: see above
                    .collect();
                let others: Vec<(&str, &str)> = others
                    .iter()
                    .map(|(name, value)| (name.as_str(), value.as_str()))
                    .collect();
                match shortcuts::refusal(&accelerator, &others) {
                    Some(reason) => {
                        row.set_accelerator(&settings.string(key));
                        row.set_subtitle(Some(&reason));
                    }
                    None => {
                        row.set_subtitle(None);
                        if settings.string(key) != accelerator {
                            let _ = settings.set_string(key, &accelerator);
                        }
                    }
                }
            }));
        }
        let weak = row.widget().downgrade();
        let mirror = row.clone();
        watch.on(settings, key, move |settings| {
            if weak.upgrade().is_some() {
                mirror.set_accelerator(&settings.string(key));
            }
        });
        {
            let row = row.clone();
            watch.defer(move || row.clear_recorded());
        }
        group.add(row.widget());
    }
    group
}

#[cfg(test)]
mod tests {
    use super::{SEARCH_MODES, modifier_footnote};
    use crate::preferences::choice_index;

    #[test]
    fn the_search_mode_table_round_trips_all_four_values() {
        for (index, value) in SEARCH_MODES.iter().enumerate() {
            assert_eq!(choice_index(&SEARCH_MODES, value), Some(index));
            assert_eq!(SEARCH_MODES[index], *value);
        }
    }

    /// TASK-3.3.1-R12: each chord the footnote names does what its sentence says, for all four
    /// combinations of the two switches, as Maccy's `refreshModifiers` does.
    #[test]
    #[allow(clippy::expect_used)]
    fn every_chord_in_the_footnote_does_what_it_says() {
        use coppy_core::select::{Modifiers, action_for};
        let modifiers = |chord: &str| Modifiers {
            ctrl: chord.contains("Ctrl+"),
            alt: chord.contains("Alt+"),
            shift: chord.contains("Shift+"),
        };
        let chord = |text: &str, ending: &str| -> String {
            text.lines()
                .find(|line| line.ends_with(ending))
                .and_then(|line| line.split("Select with ").nth(1))
                .and_then(|rest| rest.split(" pressed").next())
                .expect("a chord for every action")
                .to_string()
        };
        for paste_by_default in [false, true] {
            for remove_formatting in [false, true] {
                let text = modifier_footnote(paste_by_default, remove_formatting);
                let act = |ending| {
                    action_for(
                        modifiers(&chord(&text, ending)),
                        paste_by_default,
                        remove_formatting,
                    )
                };
                let case = format!("pbd={paste_by_default} rfd={remove_formatting}");
                let copy = act(" to copy item.");
                assert!(copy.copy && !copy.paste, "{case}: copy");
                let paste = act(" to copy and paste item.");
                assert!(paste.paste && !paste.plain, "{case}: paste");
                let plain = act(" to copy, clear formatting, and paste item.");
                assert!(plain.paste && plain.plain, "{case}: plain paste");
            }
        }
    }

    #[test]
    fn the_footnote_names_the_chords_for_both_paste_modes() {
        let off = modifier_footnote(false, false);
        assert!(off.contains("Select with Return pressed to copy item."));
        assert!(off.contains("Select with Alt+Return pressed to copy and paste item."));
        assert!(off.contains(
            "Select with Alt+Shift+Return pressed to copy, clear formatting, and paste item."
        ));
        let on = modifier_footnote(true, false);
        assert!(on.contains("Select with Alt+Return pressed to copy item."));
        assert!(on.contains("Select with Return pressed to copy and paste item."));
        assert!(on.contains(
            "Select with Ctrl+Shift+Return pressed to copy, clear formatting, and paste item."
        ));
        assert!(!off.contains("%s") && !on.contains("%s"));
    }
}
