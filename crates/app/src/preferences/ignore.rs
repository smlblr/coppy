//! SCR-09 Ignore: the applications, content types and regular expressions Coppy never records
//! (PROJECT-PLAN §5.11). Each list is its key: rows are rebuilt from it and never kept apart.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use coppy_core::rules::IgnoreRegexps;
use gettextrs::gettext;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;

use super::app_picker::{self, AppEntry};
use super::{Environment, Watch, maccy_label, maccy_plabel, page_named, switch_row};

#[cfg(test)]
pub const KEYS: &[&str] = &[
    "ignored-apps",
    "ignore-all-apps-except-listed",
    "ignored-types",
    "ignore-regexp",
];

/// What *Add* puts in the regular-expression list (§5.11).
pub const PLACEHOLDER_PATTERN: &str = "^[a-zA-Z0-9]{50}$";

/// `current` with `entry` appended; `None` when it is empty or already there.
pub fn with_entry(current: &[String], entry: &str) -> Option<Vec<String>> {
    let entry = entry.trim();
    if entry.is_empty() || current.iter().any(|existing| existing == entry) {
        return None;
    }
    let mut next = current.to_vec();
    next.push(entry.to_string());
    Some(next)
}

pub fn without_entry(current: &[String], index: usize) -> Vec<String> {
    let mut next = current.to_vec();
    if index < next.len() {
        next.remove(index);
    }
    next
}

/// The index and message of every pattern the parser rejects (§15 item 14, D5, D6).
pub fn invalid_patterns(patterns: &[String]) -> Vec<(usize, String)> {
    let (_, report) = IgnoreRegexps::compile(patterns);
    report
        .invalid
        .into_iter()
        .map(|invalid| (invalid.index, invalid.error))
        .collect()
}

fn read(settings: &gio::Settings, key: &str) -> Vec<String> {
    settings.strv(key).iter().map(ToString::to_string).collect()
}

fn write(settings: &gio::Settings, key: &str, entries: &[String]) {
    let _ = settings.set_strv(key, entries);
}

pub fn page(
    settings: &gio::Settings,
    environment: &Rc<Environment>,
    watch: &Watch,
) -> adw::PreferencesPage {
    super::ensure_dev_icons();
    let page = page_named("ignore", &gettext("Ignore"), "action-unavailable-symbolic");
    // libadwaita 1.5 is the floor (CONSTITUTION §7): the inline view switcher is 1.7's, so the
    // tabs are a stock `GtkStackSwitcher` over a `GtkStack` (DR-35).
    let stack = gtk4::Stack::builder().vhomogeneous(false).build();
    let switcher = gtk4::StackSwitcher::builder()
        .stack(&stack)
        .halign(gtk4::Align::Center)
        .build();
    // Scrolls sideways when the labels outgrow the dialog (large text): left alone, the tabs set
    // the minimum width of every page at once.
    let scrolled = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Automatic)
        .vscrollbar_policy(gtk4::PolicyType::Never)
        .propagate_natural_height(true)
        .child(&switcher)
        .build();
    let tabs = adw::PreferencesGroup::new();
    tabs.add(&scrolled);
    page.add(&tabs);

    stack.add_titled(
        &apps_tab(settings, environment, watch),
        Some("applications"),
        &maccy_label("Applications"),
    );
    stack.add_titled(
        &types_tab(settings, watch),
        Some("types"),
        &gettext("Content types"),
    );
    stack.add_titled(
        &regexps_tab(settings, watch),
        Some("regexps"),
        &maccy_plabel("RegexpTab", "Regular expressions"),
    );
    let body = adw::PreferencesGroup::new();
    body.add(&stack);
    page.add(&body);
    page
}

fn tab() -> gtk4::Box {
    gtk4::Box::new(gtk4::Orientation::Vertical, 24)
}

fn boxed_list() -> gtk4::ListBox {
    gtk4::ListBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build()
}

/// Empties `list`; the caller refills it and calls `placeholder_if_empty`.
fn clear(list: &gtk4::ListBox) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
}

/// An empty list says so in a dimmed row (a `ListBox` placeholder is not part of its tree).
fn placeholder_if_empty(list: &gtk4::ListBox, text: &str) {
    if list.first_child().is_none() {
        let row = adw::ActionRow::builder()
            .title(text)
            .activatable(false)
            .sensitive(false)
            .build();
        row.set_use_markup(false);
        list.append(&row);
    }
}

/// A flat trash button that removes entry `index` of `key`, named for assistive tech.
fn remove_button(
    settings: &gio::Settings,
    key: &'static str,
    index: usize,
    label: &str,
) -> gtk4::Button {
    let button = gtk4::Button::builder()
        .icon_name(crate::preferences::REMOVE_ICON)
        .valign(gtk4::Align::Center)
        .css_classes(["flat"])
        .tooltip_text(gettext("Remove"))
        .build();
    button.update_property(&[gtk4::accessible::Property::Label(&format!(
        "{} {label}",
        gettext("Remove")
    ))]);
    let settings = settings.clone();
    button.connect_clicked(move |_| {
        let current = read(&settings, key);
        write(&settings, key, &without_entry(&current, index));
    });
    button
}

fn pill_button(label: &str) -> gtk4::Button {
    let content = adw::ButtonContent::builder()
        .label(label)
        .icon_name("list-add-symbolic")
        .build();
    gtk4::Button::builder()
        .child(&content)
        .halign(gtk4::Align::Center)
        .css_classes(["pill"])
        .build()
}

fn apps_tab(settings: &gio::Settings, environment: &Rc<Environment>, watch: &Watch) -> gtk4::Box {
    let tab = tab();
    let intro = adw::PreferencesGroup::new();
    let describe = |settings: &gio::Settings| {
        if settings.boolean("ignore-all-apps-except-listed") {
            if settings.strv("ignored-apps").is_empty() {
                gettext(
                    "Only copies from the applications below are recorded. The list is empty, so nothing is recorded.",
                )
            } else {
                gettext("Only copies from the applications below are recorded.")
            }
        } else {
            gettext(
                "It's possible to ignore copies coming from certain applications.\nPlease note that the way it works is not bullet-proof, so it's better to use content types when possible.",
            )
        }
    };
    intro.set_description(Some(&glib::markup_escape_text(&describe(settings))));
    intro.add(&switch_row(
        settings,
        "ignore-all-apps-except-listed",
        &gettext("Ignore all applications except listed"),
        None,
    ));
    for key in ["ignore-all-apps-except-listed", "ignored-apps"] {
        let weak = intro.downgrade();
        watch.on(settings, key, move |settings| {
            if let Some(intro) = weak.upgrade() {
                intro.set_description(Some(&glib::markup_escape_text(&describe(settings))));
            }
        });
    }
    tab.append(&intro);

    let list = boxed_list();
    let rebuild = {
        let (list, settings, environment) = (list.clone(), settings.clone(), environment.clone());
        move || {
            let apps: Vec<AppEntry> = (environment.apps)();
            clear(&list);
            for (index, id) in read(&settings, "ignored-apps").iter().enumerate() {
                let row = app_picker::app_row(&apps, id);
                row.add_suffix(&remove_button(&settings, "ignored-apps", index, id));
                list.append(&row);
            }
            placeholder_if_empty(&list, &gettext("No applications"));
        }
    };
    rebuild();
    let rebuild = Rc::new(rebuild);
    {
        let (rebuild, weak) = (rebuild.clone(), list.downgrade());
        watch.on(settings, "ignored-apps", move |_| {
            if weak.upgrade().is_some() {
                rebuild();
            }
        });
    }
    tab.append(&list);

    let add = pill_button(&gettext("Add Application…"));
    {
        let (settings, environment) = (settings.clone(), environment.clone());
        add.connect_clicked(move |button| {
            let settings = settings.clone();
            app_picker::present(
                button,
                (environment.apps)(),
                Rc::new(move |id| {
                    if let Some(next) = with_entry(&read(&settings, "ignored-apps"), &id) {
                        write(&settings, "ignored-apps", &next);
                    }
                }),
            );
        });
    }
    tab.append(&add);
    tab
}

fn types_tab(settings: &gio::Settings, watch: &Watch) -> gtk4::Box {
    let tab = tab();
    let intro = adw::PreferencesGroup::new();
    intro.set_description(Some(&glib::markup_escape_text(&gettext(
        "It's possible to ignore certain content types from remembering.\nThere are none by default. Add the MIME types you want to skip, such as text/html.",
    ))));
    tab.append(&intro);

    let list = boxed_list();
    let rebuild = {
        let (list, settings) = (list.clone(), settings.clone());
        move || {
            clear(&list);
            for (index, name) in read(&settings, "ignored-types").iter().enumerate() {
                let row = adw::ActionRow::builder().title(name).build();
                row.set_use_markup(false);
                row.add_suffix(&remove_button(&settings, "ignored-types", index, name));
                list.append(&row);
            }
            placeholder_if_empty(&list, &gettext("No content types"));
        }
    };
    rebuild();
    {
        let weak = list.downgrade();
        watch.on(settings, "ignored-types", move |_| {
            if weak.upgrade().is_some() {
                rebuild();
            }
        });
    }
    tab.append(&list);

    let buttons = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    buttons.set_halign(gtk4::Align::Center);
    let add = pill_button(&gettext("Add Type…"));
    {
        let settings = settings.clone();
        add.connect_clicked(move |button| ask_for_type(button, &settings));
    }
    buttons.append(&add);
    let reset = gtk4::Button::builder()
        .label(maccy_label("Reset"))
        .css_classes(["pill"])
        .build();
    {
        let settings = settings.clone();
        reset.connect_clicked(move |_| settings.reset("ignored-types"));
    }
    let dim_when_empty = {
        let reset = reset.clone();
        move |settings: &gio::Settings| {
            reset.set_sensitive(!settings.strv("ignored-types").is_empty())
        }
    };
    dim_when_empty(settings);
    {
        let weak = reset.downgrade();
        watch.on(settings, "ignored-types", move |settings| {
            if let Some(reset) = weak.upgrade() {
                reset.set_sensitive(!settings.strv("ignored-types").is_empty());
            }
        });
    }
    buttons.append(&reset);
    tab.append(&buttons);
    tab
}

/// A name is stored as typed: capture matches the offered names, never a normalised form.
fn ask_for_type(parent: &impl IsA<gtk4::Widget>, settings: &gio::Settings) {
    let dialog = adw::AlertDialog::new(
        Some(&gettext("Add Content Type")),
        Some(&gettext("Enter a MIME type to ignore, such as text/html.")),
    );
    dialog.add_responses(&[("cancel", &gettext("Cancel")), ("add", &gettext("Add"))]);
    dialog.set_response_appearance("add", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("add"));
    dialog.set_close_response("cancel");
    let entry = gtk4::Entry::builder().activates_default(true).build();
    entry.update_property(&[gtk4::accessible::Property::Label(&gettext("Content type"))]);
    dialog.set_extra_child(Some(&entry));
    let (settings, parent) = (settings.clone(), parent.clone().upcast::<gtk4::Widget>());
    glib::MainContext::ref_thread_default().spawn_local(async move {
        if dialog.choose_future(Some(&parent)).await == "add" {
            if let Some(next) = with_entry(&read(&settings, "ignored-types"), &entry.text()) {
                write(&settings, "ignored-types", &next);
            }
        }
    });
}

fn regexps_tab(settings: &gio::Settings, watch: &Watch) -> gtk4::Box {
    let tab = tab();
    let intro = adw::PreferencesGroup::new();
    intro.set_description(Some(&glib::markup_escape_text(&gettext(
        "It's possible to ignore certain copies from remembering based on defined regular expressions.",
    ))));
    tab.append(&intro);

    let list = boxed_list();
    // The row to focus once the next rebuild has made it (a pattern was just added).
    let focus = Rc::new(Cell::new(None::<usize>));
    // The patterns the rows were built from, to tell text typed since from text applied.
    let built = Rc::new(RefCell::new(Vec::<String>::new()));
    let rebuild = {
        let (list, settings, focus) = (list.clone(), settings.clone(), focus.clone());
        let built = built.clone();
        move || {
            let patterns = read(&settings, "ignore-regexp");
            // A write rebuilds every row: text typed in another row and the focus survive it
            // (DR-36). Only an in-place change keeps the rows' meaning, so only then.
            let before = entry_rows(&list);
            let in_place = before.len() == patterns.len() && built.borrow().len() == patterns.len();
            let mut typed = vec![None::<String>; patterns.len()];
            let mut held = None;
            if in_place {
                let built = built.borrow();
                for (at, row) in before.iter().enumerate() {
                    if built[at] == patterns[at] && row.text() != built[at] {
                        typed[at] = Some(row.text().to_string());
                    }
                    if holds_focus(row) {
                        held = Some((at, row.position()));
                    }
                }
            }
            *built.borrow_mut() = patterns.clone();
            clear(&list);
            let invalid = invalid_patterns(&patterns);
            for (index, pattern) in patterns.iter().enumerate() {
                let row = adw::EntryRow::builder()
                    .title(gettext("Regular expression"))
                    .text(pattern)
                    .show_apply_button(true)
                    .build();
                row.add_suffix(&remove_button(&settings, "ignore-regexp", index, pattern));
                let problem = invalid.iter().find(|(at, _)| *at == index);
                if problem.is_some() {
                    row.add_css_class("error");
                }
                {
                    let settings = settings.clone();
                    row.connect_apply(move |row| apply_pattern(&settings, index, &row.text()));
                }
                if let Some(Some(text)) = typed.get(index) {
                    row.set_text(text);
                }
                list.append(&row);
                if focus.get() == Some(index) {
                    focus.set(None);
                    row.grab_focus();
                } else if let Some((_, position)) = held.filter(|(at, _)| *at == index) {
                    row.grab_focus();
                    row.set_position(position);
                }
                if let Some((_, message)) = problem {
                    // Colour is not the only carrier: the parser's message sits under the row.
                    let note = gtk4::Label::builder()
                        .label(message)
                        .css_classes(["error"])
                        .xalign(0.0)
                        .wrap(true)
                        .selectable(true)
                        .margin_top(6)
                        .margin_bottom(6)
                        .margin_start(12)
                        .margin_end(12)
                        .build();
                    let holder = gtk4::ListBoxRow::builder()
                        .child(&note)
                        .activatable(false)
                        .selectable(false)
                        .build();
                    list.append(&holder);
                }
            }
            placeholder_if_empty(&list, &gettext("No regular expressions"));
        }
    };
    rebuild();
    {
        let weak = list.downgrade();
        watch.on(settings, "ignore-regexp", move |_| {
            if weak.upgrade().is_some() {
                rebuild();
            }
        });
    }
    tab.append(&list);

    let add = pill_button(&gettext("Add Regular Expression"));
    {
        let (settings, focus) = (settings.clone(), focus);
        add.connect_clicked(move |_| {
            let mut patterns = read(&settings, "ignore-regexp");
            focus.set(Some(patterns.len()));
            patterns.push(PLACEHOLDER_PATTERN.to_string());
            write(&settings, "ignore-regexp", &patterns);
        });
    }
    tab.append(&add);
    tab
}

/// The pattern rows of `list`, in order (the error notes between them are not rows of it).
fn entry_rows(list: &gtk4::ListBox) -> Vec<adw::EntryRow> {
    let mut rows = Vec::new();
    let mut child = list.first_child();
    while let Some(widget) = child {
        child = widget.next_sibling();
        if let Ok(row) = widget.downcast::<adw::EntryRow>() {
            rows.push(row);
        }
    }
    rows
}

fn holds_focus(row: &adw::EntryRow) -> bool {
    row.root()
        .and_then(|root| root.focus())
        .is_some_and(|focus| focus == *row.upcast_ref::<gtk4::Widget>() || focus.is_ancestor(row))
}

/// An applied row replaces its pattern; an emptied one is removed, since an empty expression
/// would match every copy. An invalid pattern is kept as typed: the next ones still run (D5).
fn apply_pattern(settings: &gio::Settings, index: usize, text: &str) {
    let mut patterns = read(settings, "ignore-regexp");
    if index >= patterns.len() {
        return;
    }
    if text.is_empty() {
        patterns.remove(index);
    } else if patterns[index] != text {
        patterns[index] = text.to_string();
    } else {
        return;
    }
    write(settings, "ignore-regexp", &patterns);
}

#[cfg(test)]
mod tests {
    use super::{invalid_patterns, with_entry, without_entry};

    fn owned(items: &[&str]) -> Vec<String> {
        items.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn an_entry_is_added_trimmed_once_and_removed_by_position() {
        let current = owned(&["a", "b"]);
        assert_eq!(with_entry(&current, "  c "), Some(owned(&["a", "b", "c"])));
        assert_eq!(with_entry(&current, "b"), None, "a duplicate is refused");
        assert_eq!(with_entry(&current, "   "), None);
        assert_eq!(without_entry(&current, 0), owned(&["b"]));
        assert_eq!(without_entry(&current, 9), current, "no such row");
    }

    #[test]
    fn only_the_patterns_the_parser_rejects_are_marked() {
        let marked = invalid_patterns(&owned(&["ok", "(?=x)", "a(", "^b$"]));
        let indexes: Vec<usize> = marked.iter().map(|(index, _)| *index).collect();
        assert_eq!(indexes, [1, 2]);
        assert!(marked.iter().all(|(_, message)| !message.is_empty()));
    }
}
