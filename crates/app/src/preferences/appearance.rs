//! SCR-08 Appearance: where the popup opens, pins and the preview, the panel icon, and what the
//! popup shows (PROJECT-PLAN §5.11, §5.9).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gettextrs::gettext;
use gtk4::gdk;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;

use super::{Environment, Watch, choice_row, maccy_label, page_named, switch_row};

#[cfg(test)]
pub const KEYS: &[&str] = &[
    "color-scheme",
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
];

pub const POPUP_AT: [&str; 5] = ["cursor", "panel-icon", "window", "center", "last-position"];
pub use crate::color_scheme::VALUES as COLOR_SCHEME;
pub const PIN_TO: [&str; 2] = ["top", "bottom"];
pub const HIGHLIGHT: [&str; 4] = ["color", "bold", "italic", "underline"];
pub const SEARCH_VISIBILITY: [&str; 2] = ["always", "during-search"];
pub const MENU_ICON: [&str; 4] = ["coppy", "clipboard", "scissors", "paperclip"];

/// How often the page re-reads what no signal announces: the tray host and the placement outcome.
const STATE_POLL: Duration = Duration::from_secs(1);

type Listener = (usize, Rc<dyn Fn()>);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MonitorInfo {
    pub connector: String,
    pub model: String,
}

/// The monitors the popup can be sent to, in GDK's order — which is the shell's
/// (`Main.layoutManager.monitors`) on the headless shell's virtual monitors, checked 2026-10-30
/// in `ui-preferences.md`. The list follows the display.
#[derive(Clone, Default)]
pub struct Monitors {
    list: Rc<RefCell<Vec<MonitorInfo>>>,
    listeners: Rc<RefCell<Vec<Listener>>>,
    next: Rc<Cell<usize>>,
}

impl Monitors {
    pub fn from_display() -> Self {
        let this = Self::default();
        if let Some(display) = gdk::Display::default() {
            let model = display.monitors();
            let refresh = {
                let (this, model) = (this.clone(), model.clone());
                move || this.set(Self::collect(&model))
            };
            refresh();
            model.connect_items_changed(move |_, _, _, _| refresh());
        }
        this
    }

    fn collect(model: &gio::ListModel) -> Vec<MonitorInfo> {
        (0..model.n_items())
            .filter_map(|i| model.item(i).and_downcast::<gdk::Monitor>())
            .map(|monitor| MonitorInfo {
                connector: monitor
                    .connector()
                    .map(|c| c.to_string())
                    .unwrap_or_default(),
                model: monitor.model().map(|m| m.to_string()).unwrap_or_default(),
            })
            .collect()
    }

    pub fn set(&self, list: Vec<MonitorInfo>) {
        *self.list.borrow_mut() = list;
        let listeners: Vec<_> = self
            .listeners
            .borrow()
            .iter()
            .map(|(_, f)| f.clone())
            .collect();
        for listener in listeners {
            listener();
        }
    }

    fn infos(&self) -> Vec<MonitorInfo> {
        self.list.borrow().clone()
    }

    fn subscribe(&self, f: Rc<dyn Fn()>) -> usize {
        let id = self.next.get();
        self.next.set(id + 1);
        self.listeners.borrow_mut().push((id, f));
        id
    }

    fn unsubscribe(&self, id: usize) {
        self.listeners
            .borrow_mut()
            .retain(|(candidate, _)| *candidate != id);
    }
}

/// "DP-1 — DELL U2723QE": the connector first, because the model alone is the same twice over.
pub fn monitor_label(info: &MonitorInfo) -> String {
    match (info.connector.is_empty(), info.model.is_empty()) {
        (false, false) => format!("{} — {}", info.connector, info.model),
        (false, true) => info.connector.clone(),
        (true, false) => info.model.clone(),
        (true, true) => gettext("Unknown monitor"),
    }
}

/// The entry the combo shows for the stored `popup-screen`: 0 is "Active screen", n the n-th
/// monitor; a monitor that is not there shows "Active screen" and the key stays as it is (§5.9).
pub fn screen_selection(stored: i32, monitors: usize) -> u32 {
    u32::try_from(stored)
        .ok()
        .filter(|index| (*index as usize) <= monitors)
        .unwrap_or(0)
}

pub fn page(
    settings: &gio::Settings,
    environment: &Rc<Environment>,
    watch: &Watch,
) -> adw::PreferencesPage {
    super::ensure_dev_icons();
    let page = page_named(
        "appearance",
        &gettext("Appearance"),
        "applications-graphics-symbolic",
    );

    // Color scheme
    let scheme = adw::PreferencesGroup::new();
    scheme.add(&choice_row(
        settings,
        watch,
        "color-scheme",
        &gettext("Color scheme"),
        &[gettext("System"), gettext("Light"), gettext("Dark")],
        &COLOR_SCHEME,
    ));
    page.add(&scheme);

    // Popup
    let popup = adw::PreferencesGroup::new();
    let popup_at = choice_row(
        settings,
        watch,
        "popup-position",
        &maccy_label("Popup at:"),
        &[
            gettext("Cursor"),
            gettext("Panel icon"),
            gettext("Window center"),
            gettext("Screen center"),
            gettext("Last position"),
        ],
        &POPUP_AT,
    );
    popup_at.set_tooltip_text(Some(&gettext(
        "Change the location where popup appears.\nDefault: Cursor.",
    )));
    popup.add(&popup_at);
    popup.add(&screen_row(settings, &environment.monitors, watch));
    popup.add(&reset_row(settings, watch));
    page.add(&popup);

    // Pins and preview
    let pins = adw::PreferencesGroup::new();
    let pin_to = choice_row(
        settings,
        watch,
        "pin-to",
        &maccy_label("Pin to:"),
        &[gettext("Top"), gettext("Bottom")],
        &PIN_TO,
    );
    pin_to.set_tooltip_text(Some(&gettext(
        "Change the location of pinned items.\nDefault: Top.",
    )));
    pins.add(&pin_to);
    let image_height = spin_row(
        settings,
        "image-max-height",
        &maccy_label("Image height:"),
        1.0,
        200.0,
        1.0,
    );
    image_height.set_tooltip_text(Some(&gettext(
        "Maximum image preview height.\nDefault: 40.\nHint: Set to 16 to look like text items.",
    )));
    pins.add(&image_height);
    pins.add(&switch_row(
        settings,
        "open-preview-automatically",
        &gettext("Open Preview automatically"),
        None,
    ));
    let delay = spin_row(
        settings,
        "preview-delay",
        &maccy_label("Preview delay:"),
        200.0,
        100_000.0,
        100.0,
    );
    delay.set_subtitle(&gettext("Milliseconds"));
    delay.set_tooltip_text(Some(&gettext(
        "Delay in milliseconds until a preview popup is shown.\nDefault: 1500.",
    )));
    follow(settings, "open-preview-automatically", &delay);
    pins.add(&delay);
    let highlight = choice_row(
        settings,
        watch,
        "highlight-match",
        &maccy_label("Highlight matches:"),
        &[
            gettext("Color"),
            gettext("Bold"),
            gettext("Italic"),
            gettext("Underline"),
        ],
        &HIGHLIGHT,
    );
    highlight.set_tooltip_text(Some(&gettext(
        "Change the highlighting style for search matches.\nDefault: Bold.",
    )));
    pins.add(&highlight);
    let symbols = switch_row(
        settings,
        "show-special-symbols",
        &gettext("Show special symbols"),
        None,
    );
    symbols.set_tooltip_text(Some(&gettext(
        "Show newlines, tabs, leading and trailing spaces via special symbols.",
    )));
    pins.add(&symbols);
    page.add(&pins);

    // Panel
    let panel = adw::PreferencesGroup::new();
    let show_panel = switch_row(settings, "show-in-panel", &gettext("Show panel icon"), None);
    panel.add(&show_panel);
    let icon = icon_row(settings, watch);
    panel.add(&icon);
    let recent = switch_row(
        settings,
        "show-recent-copy-in-panel",
        &gettext("Show recent copy next to panel icon"),
        None,
    );
    panel.add(&recent);
    page.add(&panel);

    // Popup contents
    let contents = adw::PreferencesGroup::new();
    contents.add(&switch_row(
        settings,
        "show-search",
        &maccy_label("Show search field"),
        None,
    ));
    let visibility = choice_row(
        settings,
        watch,
        "search-visibility",
        &gettext("Visibility"),
        &[gettext("Always"), gettext("During search")],
        &SEARCH_VISIBILITY,
    );
    follow(settings, "show-search", &visibility);
    contents.add(&visibility);
    contents.add(&switch_row(
        settings,
        "show-title",
        &gettext("Show title before search field"),
        None,
    ));
    contents.add(&switch_row(
        settings,
        "show-application-icons",
        &gettext("Show application icons"),
        None,
    ));
    let swatch = switch_row(
        settings,
        "show-hex-color-swatch",
        &gettext("Show hex color swatch"),
        None,
    );
    swatch.set_tooltip_text(Some(&gettext("Show color swatch next to hex color codes.")));
    contents.add(&swatch);
    let footer = switch_row(settings, "show-footer", &gettext("Show footer"), None);
    contents.add(&footer);
    page.add(&contents);

    // What no key says: the footer's note, the tray host, the placement outcome.
    let refresh_footer = {
        let footer = footer.clone();
        move |settings: &gio::Settings| {
            let note = (!settings.boolean("show-footer"))
                .then(|| gettext("Press Ctrl+, to open Preferences"));
            footer.set_subtitle(note.as_deref().unwrap_or(""));
        }
    };
    refresh_footer(settings);
    let weak = footer.downgrade();
    watch.on(settings, "show-footer", move |settings| {
        if let Some(footer) = weak.upgrade() {
            let note = (!settings.boolean("show-footer"))
                .then(|| gettext("Press Ctrl+, to open Preferences"));
            footer.set_subtitle(note.as_deref().unwrap_or(""));
        }
    });

    let refresh_state: Rc<dyn Fn(&gio::Settings)> = {
        let environment = environment.clone();
        let (show_panel, icon, recent, popup_at) = (
            show_panel.clone(),
            icon.clone(),
            recent.clone(),
            popup_at.clone(),
        );
        Rc::new(move |settings: &gio::Settings| {
            let available = (environment.panel_available)();
            let on = settings.boolean("show-in-panel");
            show_panel.set_sensitive(available);
            let missing = if available {
                String::new()
            } else {
                gettext("No panel tray available")
            };
            show_panel.set_subtitle(&missing);
            icon.set_sensitive(available && on);
            recent.set_sensitive(available && on);
            let degraded = if (environment.placement_degraded)() {
                gettext(
                    "Cursor, Window center and Last position open at the screen centre on this desktop",
                )
            } else {
                String::new()
            };
            popup_at.set_subtitle(&degraded);
        })
    };
    refresh_state(settings);
    {
        let (refresh_state, settings) = (refresh_state.clone(), settings.clone());
        let weak = show_panel.downgrade();
        let source = glib::timeout_add_local(STATE_POLL, move || {
            if weak.upgrade().is_none() {
                return glib::ControlFlow::Break;
            }
            refresh_state(&settings);
            glib::ControlFlow::Continue
        });
        watch.defer(move || source.remove());
    }
    {
        let refresh_state = refresh_state.clone();
        let weak = show_panel.downgrade();
        watch.on(settings, "show-in-panel", move |settings| {
            if weak.upgrade().is_some() {
                refresh_state(settings);
            }
        });
    }
    page
}

fn spin_row(
    settings: &gio::Settings,
    key: &str,
    title: &str,
    min: f64,
    max: f64,
    step: f64,
) -> adw::SpinRow {
    let row = adw::SpinRow::with_range(min, max, step);
    row.set_title(title);
    super::note_bound(key);
    settings.bind(key, &row, "value").build();
    row
}

/// `row` is usable only while the boolean `key` is on; the binding follows external changes too.
fn follow(settings: &gio::Settings, key: &str, row: &impl IsA<glib::Object>) {
    settings
        .bind(key, row, "sensitive")
        .flags(gio::SettingsBindFlags::GET)
        .build();
}

/// *Screen*: "Active screen", then each monitor; shown only with more than one monitor. A stored
/// index with no monitor behind it shows "Active screen" and is left in the key.
fn screen_row(settings: &gio::Settings, monitors: &Monitors, watch: &Watch) -> adw::ComboRow {
    let model = gtk4::StringList::new(&[]);
    let row = adw::ComboRow::builder()
        .title(gettext("Screen"))
        .model(&model)
        .build();
    let syncing = Rc::new(Cell::new(false));
    let rebuild = {
        let (row, model, monitors, syncing) = (
            row.clone(),
            model.clone(),
            monitors.clone(),
            syncing.clone(),
        );
        move |settings: &gio::Settings| {
            let infos = monitors.infos();
            syncing.set(true);
            let mut labels = vec![gettext("Active screen")];
            labels.extend(infos.iter().map(monitor_label));
            let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
            model.splice(0, model.n_items(), &labels);
            row.set_selected(screen_selection(settings.int("popup-screen"), infos.len()));
            row.set_visible(infos.len() > 1);
            syncing.set(false);
        }
    };
    rebuild(settings);
    {
        let (settings, syncing) = (settings.clone(), syncing.clone());
        row.connect_selected_notify(move |row| {
            let chosen = i32::try_from(row.selected()).unwrap_or(0);
            if !syncing.get() && settings.int("popup-screen") != chosen {
                let _ = settings.set_int("popup-screen", chosen);
            }
        });
    }
    {
        let weak = row.downgrade();
        let (rebuild_for_key, count) = (rebuild.clone(), monitors.clone());
        watch.on(settings, "popup-screen", move |settings| {
            if weak.upgrade().is_some() {
                // The list is rebuilt, not just reselected: the same path as a monitor change.
                let _ = &count;
                rebuild_for_key(settings);
            }
        });
    }
    {
        let settings = settings.clone();
        let id = monitors.subscribe(Rc::new(move || rebuild(&settings)));
        let monitors = monitors.clone();
        watch.defer(move || monitors.unsubscribe(id));
    }
    row
}

/// *Reset position* puts `window-position` back to its default; dimmed while it already is.
fn reset_row(settings: &gio::Settings, watch: &Watch) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(maccy_label("Reset position"))
        .build();
    let button = gtk4::Button::builder()
        .label(gettext("Reset"))
        .valign(gtk4::Align::Center)
        .build();
    row.add_suffix(&button);
    row.set_activatable_widget(Some(&button));
    let at_default = |settings: &gio::Settings| {
        settings
            .default_value("window-position")
            .is_some_and(|default| default == settings.value("window-position"))
    };
    row.set_sensitive(!at_default(settings));
    {
        let settings = settings.clone();
        button.connect_clicked(move |_| settings.reset("window-position"));
    }
    let weak = row.downgrade();
    watch.on(settings, "window-position", move |settings| {
        if let Some(row) = weak.upgrade() {
            row.set_sensitive(!at_default(settings));
        }
    });
    row
}

/// *Icon*: the four panel glyphs, each shown beside its name (DESIGN-ICONOGRAPHY → Panel icon).
fn icon_row(settings: &gio::Settings, watch: &Watch) -> adw::ComboRow {
    let row = choice_row(
        settings,
        watch,
        "menu-icon",
        &gettext("Icon"),
        &[
            gettext("Coppy"),
            gettext("Clipboard"),
            gettext("Scissors"),
            gettext("Paperclip"),
        ],
        &MENU_ICON,
    );
    let factory = || {
        let factory = gtk4::SignalListItemFactory::new();
        factory.connect_setup(|_, item| {
            let Some(item) = item.downcast_ref::<gtk4::ListItem>() else {
                return;
            };
            let cell = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            let image = gtk4::Image::new();
            image.set_accessible_role(gtk4::AccessibleRole::Presentation);
            let label = gtk4::Label::new(None);
            label.set_xalign(0.0);
            cell.append(&image);
            cell.append(&label);
            item.set_child(Some(&cell));
        });
        factory.connect_bind(|_, item| {
            let Some(item) = item.downcast_ref::<gtk4::ListItem>() else {
                return;
            };
            let Some(cell) = item.child().and_downcast::<gtk4::Box>() else {
                return;
            };
            let name = item
                .item()
                .and_downcast::<gtk4::StringObject>()
                .map(|object| object.string());
            if let (Some(image), Some(label)) = (
                cell.first_child().and_downcast::<gtk4::Image>(),
                cell.last_child().and_downcast::<gtk4::Label>(),
            ) {
                let glyph = MENU_ICON
                    .get(item.position() as usize)
                    .map_or("coppy", |value| *value);
                image.set_icon_name(Some(crate::tray::icon_name(glyph, false)));
                label.set_text(name.as_deref().unwrap_or(""));
            }
        });
        factory
    };
    row.set_factory(Some(&factory()));
    row.set_list_factory(Some(&factory()));
    row
}

#[cfg(test)]
mod tests {
    use super::{
        COLOR_SCHEME, HIGHLIGHT, MENU_ICON, MonitorInfo, PIN_TO, POPUP_AT, SEARCH_VISIBILITY,
        monitor_label, screen_selection,
    };
    use crate::preferences::choice_index;

    #[test]
    fn every_combo_table_round_trips_its_values() {
        let tables: [&[&str]; 6] = [
            &COLOR_SCHEME,
            &POPUP_AT,
            &PIN_TO,
            &HIGHLIGHT,
            &SEARCH_VISIBILITY,
            &MENU_ICON,
        ];
        for table in tables {
            for (index, value) in table.iter().enumerate() {
                assert_eq!(choice_index(table, value), Some(index));
            }
        }
    }

    #[test]
    fn a_monitor_is_named_by_connector_and_model() {
        let info = |connector: &str, model: &str| MonitorInfo {
            connector: connector.to_string(),
            model: model.to_string(),
        };
        assert_eq!(
            monitor_label(&info("DP-1", "DELL U2723QE")),
            "DP-1 — DELL U2723QE"
        );
        assert_eq!(monitor_label(&info("HDMI-1", "")), "HDMI-1");
        assert_eq!(monitor_label(&info("", "DELL")), "DELL");
    }

    #[test]
    fn the_screen_row_shows_active_screen_for_zero_and_for_a_missing_monitor() {
        assert_eq!(screen_selection(0, 2), 0);
        assert_eq!(screen_selection(1, 2), 1);
        assert_eq!(screen_selection(2, 2), 2);
        assert_eq!(screen_selection(5, 2), 0, "no fifth monitor");
        assert_eq!(screen_selection(-1, 2), 0);
    }
}
