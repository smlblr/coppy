//! SCR-10 Advanced: capture, clearing, the command line, a paste key per application, and the
//! GNOME bridge and text recognition status rows (PROJECT-PLAN §5.11; C-038, C-039, C-045).

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Duration;

use coppy_desktop::popup::Combo;
use gettextrs::gettext;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;

use super::app_picker::{self, AppEntry};
use super::{Environment, Watch, gettext_noop, page_named, switch_row};
use crate::banner::{self, BannerButton, BannerInputs, BridgeView};
use crate::ocr_worker::OcrStatus;

#[cfg(test)]
pub const KEYS: &[&str] = &[
    "ignore-events",
    "clear-on-quit",
    "clear-system-clipboard",
    "cli-paste",
    "paste-key-overrides",
];

/// The five paste keys, in the order the combo lists them (§5.8).
const PASTE_KEYS: [Combo; 5] = [
    Combo::ShiftInsert,
    Combo::CtrlShiftInsert,
    Combo::CtrlV,
    Combo::CtrlShiftV,
    Combo::None,
];

/// How often the bridge row re-reads the app's settled view; the app announces no change.
const STATE_POLL: Duration = Duration::from_secs(1);

pub type Overrides = BTreeMap<String, String>;

/// What the bridge row last drew: the view and the versions it carried.
type Drawn = Option<(BridgeView, Option<(u32, String)>)>;

pub fn paste_key_index(value: &str) -> Option<usize> {
    PASTE_KEYS.iter().position(|combo| combo.as_wire() == value)
}

/// `overrides` with `app` set to `value`; `None` for an empty id or a value outside the five names.
pub fn with_override(overrides: &Overrides, app: &str, value: &str) -> Option<Overrides> {
    let app = app.trim();
    if app.is_empty() || Combo::from_wire(value).is_none() {
        return None;
    }
    let mut next = overrides.clone();
    next.insert(app.to_string(), value.to_string());
    Some(next)
}

pub fn without_override(overrides: &Overrides, app: &str) -> Overrides {
    let mut next = overrides.clone();
    next.remove(app);
    next
}

fn read_overrides(settings: &gio::Settings) -> Overrides {
    settings
        .value("paste-key-overrides")
        .get::<std::collections::HashMap<String, String>>()
        .unwrap_or_default()
        .into_iter()
        .collect()
}

fn write_overrides(settings: &gio::Settings, overrides: &Overrides) {
    let _ = settings.set_value("paste-key-overrides", &overrides.to_variant());
}

/// A condition's wording for the status row: the banner's, verbatim (C-038).
pub fn bridge_title(view: &BridgeView) -> Option<(String, Option<BannerButton>)> {
    let inputs = BannerInputs {
        bridge: view.clone(),
        capture_pause: None,
        set_aside: None,
        ignore_events: false,
    };
    let banner = banner::banner_for(&inputs)?;
    Some((banner::copy(&banner.condition), banner.button))
}

/// The status row exists for GNOME's bridge; elsewhere only a problem is worth a row.
fn status_shown(is_gnome: bool, view: &BridgeView) -> bool {
    is_gnome
        || matches!(
            view,
            BridgeView::Unsupported | BridgeView::KdeCaptureLost | BridgeView::KdeScriptMissing
        )
}

pub fn page(
    settings: &gio::Settings,
    environment: &Rc<Environment>,
    watch: &Watch,
) -> adw::PreferencesPage {
    super::ensure_dev_icons();
    let page = page_named(
        "advanced",
        &gettext("Advanced"),
        "preferences-other-symbolic",
    );

    let capture = adw::PreferencesGroup::new();
    capture.add(&switch_row(
        settings,
        "ignore-events",
        &gettext("Turn off"),
        Some(&gettext(
            "Temporarily ignore all new copies. Middle-click the panel icon to do the same; its menu can ignore only the next copy.",
        )),
    ));
    page.add(&capture);

    let clearing = adw::PreferencesGroup::new();
    let on_quit = switch_row(
        settings,
        "clear-on-quit",
        &gettext("Clear history on quit"),
        None,
    );
    on_quit.set_tooltip_text(Some(&gettext(
        "Automatically remove all unpinned items before quitting the application.",
    )));
    clearing.add(&on_quit);
    let system = switch_row(
        settings,
        "clear-system-clipboard",
        &gettext("Clear the system clipboard too"),
        None,
    );
    system.set_tooltip_text(Some(&gettext(
        "When enabled, clearing the history would also clear the current system clipboard.",
    )));
    clearing.add(&system);
    page.add(&clearing);

    let command = adw::PreferencesGroup::builder()
        .title(gettext("Command line"))
        .build();
    command.add(&switch_row(
        settings,
        "cli-paste",
        &gettext("Allow coppy select --paste"),
        Some(&gettext(
            "Lets scripts paste into the focused window. Off, they only copy.",
        )),
    ));
    page.add(&command);

    page.add(&paste_keys(settings, environment, watch));
    page.add(&bridge_group(environment, watch));
    page.add(&ocr_group(environment, &page));
    page
}

fn paste_keys(
    settings: &gio::Settings,
    environment: &Rc<Environment>,
    watch: &Watch,
) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder()
        .title(gettext("Paste key per application"))
        .description(glib::markup_escape_text(&gettext(
            "Coppy pastes with Shift+Insert, and with Ctrl+Shift+Insert in terminals. Choose another key for an application that needs one.",
        )))
        .build();
    let list = gtk4::ListBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build();
    let rows: Rc<RefCell<Vec<(String, adw::ComboRow)>>> = Rc::default();
    let rebuild = {
        let (list, settings, environment, rows) = (
            list.clone(),
            settings.clone(),
            environment.clone(),
            rows.clone(),
        );
        move || {
            let apps: Vec<AppEntry> = (environment.apps)();
            while let Some(child) = list.first_child() {
                list.remove(&child);
            }
            rows.borrow_mut().clear();
            let overrides = read_overrides(&settings);
            for (app, value) in &overrides {
                let labels: Vec<String> = [
                    gettext_noop("Shift+Insert"),
                    gettext_noop("Ctrl+Shift+Insert"),
                    gettext_noop("Ctrl+V"),
                    gettext_noop("Ctrl+Shift+V"),
                    gettext_noop("None"),
                ]
                .iter()
                .map(|label| gettext(*label)) // i18n-dynamic: `gettext_noop` above
                .collect();
                let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
                let row = adw::ComboRow::builder()
                    .model(&gtk4::StringList::new(&labels))
                    .build();
                app_picker::describe_app(&row, &apps, app);
                row.set_selected(paste_key_index(value).unwrap_or(0) as u32);
                {
                    let (settings, app) = (settings.clone(), app.clone());
                    row.connect_selected_notify(move |row| {
                        let Some(combo) = PASTE_KEYS.get(row.selected() as usize) else {
                            return;
                        };
                        let current = read_overrides(&settings);
                        if current.get(&app).map(String::as_str) != Some(combo.as_wire()) {
                            if let Some(next) = with_override(&current, &app, combo.as_wire()) {
                                write_overrides(&settings, &next);
                            }
                        }
                    });
                }
                let remove = gtk4::Button::builder()
                    .icon_name(crate::preferences::REMOVE_ICON)
                    .valign(gtk4::Align::Center)
                    .css_classes(["flat"])
                    .tooltip_text(gettext("Remove"))
                    .build();
                remove.update_property(&[gtk4::accessible::Property::Label(&format!(
                    "{} {app}",
                    gettext("Remove")
                ))]);
                {
                    let (settings, app) = (settings.clone(), app.clone());
                    remove.connect_clicked(move |_| {
                        write_overrides(
                            &settings,
                            &without_override(&read_overrides(&settings), &app),
                        );
                    });
                }
                row.add_suffix(&remove);
                list.append(&row);
                rows.borrow_mut().push((app.clone(), row));
            }
            if overrides.is_empty() {
                let row = adw::ActionRow::builder()
                    .title(gettext("No applications"))
                    .activatable(false)
                    .sensitive(false)
                    .build();
                list.append(&row);
            }
        }
    };
    rebuild();
    {
        let weak = list.downgrade();
        let rows = rows.clone();
        watch.on(settings, "paste-key-overrides", move |settings| {
            if weak.upgrade().is_none() {
                return;
            }
            // A changed key alone moves the combo; rebuilding would drop the focus it holds (DR-36).
            let overrides = read_overrides(settings);
            let same_applications = {
                let rows = rows.borrow();
                !rows.is_empty()
                    && rows.len() == overrides.len()
                    && rows.iter().all(|(app, _)| overrides.contains_key(app))
            };
            if same_applications {
                for (app, row) in rows.borrow().iter() {
                    let wanted = paste_key_index(&overrides[app]).unwrap_or(0) as u32;
                    if row.selected() != wanted {
                        row.set_selected(wanted);
                    }
                }
            } else {
                rebuild();
            }
        });
    }
    group.add(&list);
    let add = gtk4::Button::builder()
        .child(
            &adw::ButtonContent::builder()
                .label(gettext("Add Application…"))
                .icon_name("list-add-symbolic")
                .build(),
        )
        .halign(gtk4::Align::Center)
        .css_classes(["pill"])
        .margin_top(12)
        .build();
    {
        let (settings, environment) = (settings.clone(), environment.clone());
        add.connect_clicked(move |button| {
            let settings = settings.clone();
            let rows = rows.clone();
            app_picker::present(
                button,
                (environment.apps)(),
                Rc::new(move |id| {
                    let current = read_overrides(&settings);
                    if current.contains_key(&id) {
                        // Already listed: take the user to its row instead of adding it twice.
                        if let Some((_, row)) = rows.borrow().iter().find(|(app, _)| *app == id) {
                            row.grab_focus();
                        }
                    } else if let Some(next) =
                        with_override(&current, &id, Combo::ShiftInsert.as_wire())
                    {
                        write_overrides(&settings, &next);
                    }
                }),
            );
        });
    }
    group.add(&add);
    group
}

/// One status row for the GNOME extension: connected with the versions, or the banner's own
/// wording and button for what is wrong. Nothing is pressed for the user (§16.4 item 2).
fn bridge_group(environment: &Rc<Environment>, watch: &Watch) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder()
        .title(gettext("GNOME bridge"))
        .build();
    let row = adw::ActionRow::new();
    row.set_use_markup(false);
    row.set_subtitle_lines(0);
    group.add(&row);
    let shown: Rc<RefCell<Drawn>> = Rc::default();
    let buttons: Rc<RefCell<Vec<gtk4::Button>>> = Rc::default();
    let refresh = {
        let (environment, row, group) = (environment.clone(), row.clone(), group.clone());
        move || {
            let status = (environment.bridge)();
            let shown_here = status_shown((environment.is_gnome)(), &status.view);
            group.set_visible(shown_here);
            if !shown_here {
                return;
            }
            if matches!(status.view, BridgeView::Transient | BridgeView::NotGnome) {
                return;
            }
            if matches!(
                status.view,
                BridgeView::KdeCaptureLost | BridgeView::KdeScriptMissing
            ) {
                group.set_title("KDE Plasma");
            }
            let now = (status.view.clone(), status.versions.clone());
            if shown.borrow().as_ref() == Some(&now) {
                return;
            }
            *shown.borrow_mut() = Some(now);
            for button in buttons.borrow_mut().drain(..) {
                row.remove(&button);
            }
            row.set_subtitle("");
            match bridge_title(&status.view) {
                None => {
                    row.set_title(&gettext("Connected"));
                    if let Some((protocol, shell)) = &status.versions {
                        row.set_subtitle(&format!(
                            "{} {protocol} · GNOME Shell {shell}",
                            gettext("Protocol")
                        ));
                    }
                }
                Some((title, button)) => {
                    row.set_title(&title);
                    let (label, action): (String, Rc<dyn Fn()>) = match button {
                        Some(BannerButton::Enable) => {
                            (gettext("Enable"), environment.bridge_actions.enable.clone())
                        }
                        Some(BannerButton::LogOut) => (
                            gettext("Log out now"),
                            environment.bridge_actions.logout.clone(),
                        ),
                        _ => return,
                    };
                    let button = gtk4::Button::builder()
                        .label(label)
                        .valign(gtk4::Align::Center)
                        .build();
                    button.connect_clicked(move |_| action());
                    row.add_suffix(&button);
                    buttons.borrow_mut().push(button);
                }
            }
        }
    };
    refresh();
    let refresh = Rc::new(refresh);
    let weak = row.downgrade();
    watch.every(STATE_POLL, move || {
        if weak.upgrade().is_none() {
            return false;
        }
        refresh();
        true
    });
    group
}

/// One status row: recognised with Tesseract's version and languages, or how to get it. The
/// check runs off the GTK thread each time the page is shown (C-039).
fn ocr_group(environment: &Rc<Environment>, page: &adw::PreferencesPage) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder()
        .title(gettext("Text recognition"))
        .build();
    let row = adw::ActionRow::builder()
        .title(gettext("Checking…"))
        .build();
    row.set_use_markup(false);
    row.set_title_lines(0);
    group.add(&row);
    let refresh = {
        let (environment, row) = (environment.clone(), row.clone());
        move || {
            let (environment, row) = (environment.clone(), row.clone());
            glib::MainContext::ref_thread_default().spawn_local(async move {
                let status = (environment.ocr)().await;
                row.set_title(&match status {
                    OcrStatus::On { version, languages } => gettext(
                        "Text in copied images is recognised with Tesseract %s (languages: %s)",
                    )
                    .replacen("%s", &version, 1)
                    .replacen("%s", &languages.join(", "), 1),
                    OcrStatus::Off => gettext(
                        "Install the tesseract-ocr package to search copied images by their text",
                    ),
                });
            });
        }
    };
    refresh();
    page.connect_map(move |_| refresh());
    group
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::{Overrides, bridge_title, paste_key_index, with_override, without_override};
    use crate::banner::{self, BannerButton, BridgeView, Condition};

    #[test]
    fn the_paste_key_table_holds_the_five_wire_names_in_order() {
        let names = [
            "shift-insert",
            "ctrl-shift-insert",
            "ctrl-v",
            "ctrl-shift-v",
            "none",
        ];
        for (index, name) in names.iter().enumerate() {
            assert_eq!(paste_key_index(name), Some(index));
        }
        assert_eq!(paste_key_index("ctrl-c"), None);
    }

    #[test]
    fn the_dictionary_edits_add_change_remove_and_refuse_an_unknown_value() {
        let empty = Overrides::new();
        let one = with_override(&empty, " org.gnome.Ptyxis ", "ctrl-shift-insert").expect("added");
        assert_eq!(
            one.get("org.gnome.Ptyxis").map(String::as_str),
            Some("ctrl-shift-insert")
        );
        let changed = with_override(&one, "org.gnome.Ptyxis", "ctrl-v").expect("changed");
        assert_eq!(changed.len(), 1);
        assert_eq!(changed["org.gnome.Ptyxis"], "ctrl-v");
        assert_eq!(
            with_override(&changed, "x", "ctrl-c"),
            None,
            "an unknown value"
        );
        assert_eq!(with_override(&changed, "  ", "ctrl-v"), None, "an empty id");
        assert!(without_override(&changed, "org.gnome.Ptyxis").is_empty());
    }

    #[test]
    fn off_gnome_the_status_row_shows_only_a_problem() {
        for view in [BridgeView::Ok, BridgeView::Transient, BridgeView::NotGnome] {
            assert!(super::status_shown(true, &view), "{view:?}");
            assert!(!super::status_shown(false, &view), "{view:?}");
        }
        for view in [
            BridgeView::Unsupported,
            BridgeView::KdeCaptureLost,
            BridgeView::KdeScriptMissing,
        ] {
            assert!(super::status_shown(false, &view), "{view:?}");
        }
    }

    #[test]
    fn each_bridge_condition_reads_as_the_banner_does() {
        for (view, condition, button) in [
            (BridgeView::NotInstalled, Condition::NotInstalled, None),
            (
                BridgeView::NeedsLogout,
                Condition::NeedsLogout,
                Some(BannerButton::LogOut),
            ),
            (
                BridgeView::Disabled,
                Condition::Disabled,
                Some(BannerButton::Enable),
            ),
            (
                BridgeView::OutOfDate,
                Condition::CannotRun { out_of_date: true },
                None,
            ),
            (
                BridgeView::Error,
                Condition::CannotRun { out_of_date: false },
                None,
            ),
            (
                BridgeView::ProtocolSkew { protocol: 9 },
                Condition::ProtocolSkew,
                Some(BannerButton::LogOut),
            ),
        ] {
            let (title, shown) = bridge_title(&view).expect("a problem has wording");
            assert_eq!(title, banner::copy(&condition), "{view:?}");
            assert_eq!(shown, button, "{view:?}");
        }
        assert!(
            bridge_title(&BridgeView::Ok).is_none(),
            "connected has no banner"
        );
    }
}
