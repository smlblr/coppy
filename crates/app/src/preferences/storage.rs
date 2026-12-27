//! SCR-07 Storage: which kinds are kept, how many items and megabytes, and in what order
//! (PROJECT-PLAN §5.11).

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gettextrs::gettext;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;

use super::{
    Environment, Watch, choice_row, gettext_noop, maccy_label, maccy_plabel, number_row, page_named,
};

#[cfg(test)]
pub const KEYS: &[&str] = &[
    "enabled-types",
    "history-size",
    "history-max-megabytes",
    "sort-by",
];

/// The group order `enabled-types` is always written in (the schema default's).
const KINDS: [&str; 3] = ["text", "images", "files"];

pub const SORT_BY: [&str; 3] = ["last-copied-at", "first-copied-at", "number-of-copies"];

/// `current` with `kind` added or removed, in canonical order and without duplicates; anything
/// that is not one of the three kinds is dropped.
pub fn with_kind(current: &[String], kind: &str, on: bool) -> Vec<String> {
    KINDS
        .iter()
        .filter(|candidate| {
            if **candidate == kind {
                on
            } else {
                current.iter().any(|entry| entry == *candidate)
            }
        })
        .map(|candidate| candidate.to_string())
        .collect()
}

fn kind_enabled(settings: &gio::Settings, kind: &str) -> bool {
    settings
        .strv("enabled-types")
        .iter()
        .any(|entry| entry.as_str() == kind)
}

pub fn page(
    settings: &gio::Settings,
    environment: &Rc<Environment>,
    watch: &Watch,
) -> adw::PreferencesPage {
    let page = page_named("storage", &gettext("Storage"), "drive-harddisk-symbolic");

    let save = adw::PreferencesGroup::builder()
        .title(glib::markup_escape_text(&maccy_label("Save:")))
        .build();
    for (kind, title) in [
        ("files", gettext_noop("Files")),
        ("images", gettext_noop("Images")),
        ("text", gettext_noop("Text")),
    ] {
        let row = adw::SwitchRow::builder().title(gettext(title)).build(); // i18n-dynamic: `gettext_noop` above
        row.set_active(kind_enabled(settings, kind));
        {
            let settings = settings.clone();
            row.connect_active_notify(move |row| {
                // A row the key just moved agrees with it already: writing would only
                // normalise an external writer's order.
                if kind_enabled(&settings, kind) == row.is_active() {
                    return;
                }
                let current: Vec<String> = settings
                    .strv("enabled-types")
                    .iter()
                    .map(ToString::to_string)
                    .collect();
                let wanted = with_kind(&current, kind, row.is_active());
                if wanted != current {
                    let _ = settings.set_strv("enabled-types", wanted.as_slice());
                }
            });
        }
        let weak = row.downgrade();
        watch.on(settings, "enabled-types", move |settings| {
            if let Some(row) = weak.upgrade() {
                let wanted = kind_enabled(settings, kind);
                if row.is_active() != wanted {
                    row.set_active(wanted);
                }
            }
        });
        save.add(&row);
    }
    describe_save(&save, settings);
    let weak = save.downgrade();
    watch.on(settings, "enabled-types", move |settings| {
        if let Some(save) = weak.upgrade() {
            describe_save(&save, settings);
        }
    });
    page.add(&save);

    let size = adw::PreferencesGroup::new();
    let items = number_row(1.0, 999.0, 1.0);
    items.set_title(&maccy_plabel("StorageSettings/Size", "Size:"));
    items.set_tooltip_text(Some(&gettext(
        "Number of history items to keep.\nDefault: 200.",
    )));
    ask_before_shortening(&items, settings, environment, watch);
    size.add(&items);
    let megabytes = number_row(64.0, 4096.0, 64.0);
    megabytes.set_title(&gettext("Storage limit"));
    megabytes.set_subtitle(&gettext(
        "Megabytes the history may use; the oldest unpinned items go first",
    ));
    super::note_bound("history-max-megabytes");
    settings
        .bind("history-max-megabytes", &megabytes, "value")
        .build();
    size.add(&megabytes);
    page.add(&size);

    let sort = adw::PreferencesGroup::new();
    let labels = [
        gettext("Time of last copy"),
        gettext("Time of first copy"),
        gettext("Number of copies"),
    ];
    sort.add(&choice_row(
        settings,
        watch,
        "sort-by",
        &maccy_label("Sort by:"),
        &labels,
        &SORT_BY,
    ));
    page.add(&sort);
    page
}

/// Long enough that holding the minus button asks once, at the value it stops on.
const ASK_AFTER: Duration = Duration::from_millis(800);

/// `history-size` behind `row`: a value the history fits is written at once; one that would delete
/// items is written only after the user agrees, and closing Preferences first keeps the old one (C-090).
fn ask_before_shortening(
    row: &adw::SpinRow,
    settings: &gio::Settings,
    environment: &Rc<Environment>,
    watch: &Watch,
) {
    let pending: Rc<RefCell<Option<glib::SourceId>>> = Rc::default();
    let cancel = {
        let pending = pending.clone();
        move || {
            if let Some(source) = pending.borrow_mut().take() {
                source.remove();
            }
        }
    };
    row.set_value(f64::from(settings.int("history-size")));
    {
        let (settings, environment, cancel) =
            (settings.clone(), environment.clone(), cancel.clone());
        row.connect_value_notify(move |row| {
            cancel();
            let wanted = row.value() as i32;
            let current = settings.int("history-size");
            if wanted == current {
                return;
            }
            if wanted > current || excess(&environment, wanted) == 0 {
                let _ = settings.set_int("history-size", wanted);
                return;
            }
            let (weak, settings, environment, done) = (
                row.downgrade(),
                settings.clone(),
                environment.clone(),
                pending.clone(),
            );
            let source = glib::timeout_add_local_once(ASK_AFTER, move || {
                done.borrow_mut().take();
                if let Some(row) = weak.upgrade() {
                    ask_to_shorten(&row, &settings, excess(&environment, wanted), wanted);
                }
            });
            *pending.borrow_mut() = Some(source);
        });
    }
    let weak = row.downgrade();
    watch.on(settings, "history-size", move |settings| {
        if let Some(row) = weak.upgrade() {
            row.set_value(f64::from(settings.int("history-size")));
        }
    });
    watch.defer(cancel);
}

/// How many unpinned items a history of `size` has no room for.
fn excess(environment: &Environment, size: i32) -> usize {
    (environment.unpinned)().saturating_sub(usize::try_from(size).unwrap_or(0))
}

fn ask_to_shorten(row: &adw::SpinRow, settings: &gio::Settings, excess: usize, wanted: i32) {
    let dialog = adw::AlertDialog::new(
        Some(&gettext("Shorten the history?")),
        Some(
            &gettext("Unpinned items deleted from the end of the list at the next copy: {}")
                .replace("{}", &excess.to_string()),
        ),
    );
    dialog.add_responses(&[
        ("cancel", &gettext("Cancel")),
        ("shorten", &gettext("Delete")),
    ]);
    dialog.set_response_appearance("shorten", adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    let (row, settings) = (row.clone(), settings.clone());
    glib::MainContext::ref_thread_default().spawn_local(async move {
        if dialog.choose_future(Some(&row)).await == "shorten" {
            let _ = settings.set_int("history-size", wanted);
        } else {
            row.set_value(f64::from(settings.int("history-size")));
        }
    });
}

/// Maccy's description, or — with every kind off — the warning, as text in the stock error
/// colour (never colour alone).
fn describe_save(group: &adw::PreferencesGroup, settings: &gio::Settings) {
    let none = settings.strv("enabled-types").is_empty();
    let text = if none {
        gettext("Nothing will be recorded while Files, Images and Text are all off.")
    } else {
        gettext("Change what types of copied content should be stored.")
    };
    group.set_description(Some(&glib::markup_escape_text(&text)));
    for label in super::descendant_labels(group) {
        if label.text() == text.as_str() {
            if none {
                label.add_css_class("error");
            } else {
                label.remove_css_class("error");
            }
        } else if label.has_css_class("error") {
            label.remove_css_class("error");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{SORT_BY, with_kind};
    use crate::preferences::choice_index;

    fn owned(kinds: &[&str]) -> Vec<String> {
        kinds.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn toggling_a_kind_keeps_the_canonical_order_for_all_eight_combinations() {
        let all = ["text", "images", "files"];
        for bits in 0..8u8 {
            let current: Vec<&str> = (0..3)
                .filter(|i| bits & (1 << i) != 0)
                .map(|i| all[i])
                .collect();
            for (index, kind) in all.iter().enumerate() {
                for on in [false, true] {
                    // Presented in click order, not canonical order.
                    let mut shuffled = owned(&current);
                    shuffled.reverse();
                    let result = with_kind(&shuffled, kind, on);
                    let expected: Vec<String> = (0..3)
                        .filter(|i| {
                            if *i == index {
                                on
                            } else {
                                bits & (1 << i) != 0
                            }
                        })
                        .map(|i| all[i].to_string())
                        .collect();
                    assert_eq!(result, expected, "{current:?} {kind} {on}");
                }
            }
        }
    }

    #[test]
    fn a_duplicate_or_unknown_entry_is_dropped_on_the_next_write() {
        let current = owned(&["files", "files", "bogus", "text"]);
        assert_eq!(
            with_kind(&current, "images", true),
            owned(&["text", "images", "files"])
        );
    }

    #[test]
    fn the_sort_table_round_trips() {
        for (index, value) in SORT_BY.iter().enumerate() {
            assert_eq!(choice_index(&SORT_BY, value), Some(index));
        }
    }
}
