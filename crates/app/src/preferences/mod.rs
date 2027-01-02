//! The Preferences window (TASK-3.3.1): one `AdwPreferencesDialog` with the five panes
//! SCR-06…SCR-10, every row bound to its key so the change applies through the live handlers of
//! `settings.rs` (nothing here applies a setting itself).

use std::cell::RefCell;
use std::rc::Rc;

use gettextrs::{gettext, pgettext};
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::banner::BridgeView;
use crate::ocr_worker::OcrStatus;
use crate::shortcut_row::ShortcutActions;

mod advanced;
#[cfg(test)]
pub(crate) use advanced::bridge_title;
mod app_picker;
mod appearance;
mod general;
mod ignore;
mod storage;

#[cfg(test)]
mod coverage_tests;

pub const PAGE_NAMES: [&str; 5] = ["general", "storage", "appearance", "ignore", "advanced"];

/// SCR-06 → Pinned at pre-flight: "drawn 640 × 600 with the page scrolling".
pub const CONTENT_WIDTH: i32 = 640;
pub const CONTENT_HEIGHT: i32 = 600;

/// What the panes read from the running app; the later panes add to it.
pub struct Environment {
    pub shortcuts: ShortcutActions,
    pub monitors: appearance::Monitors,
    /// How many unpinned items the history holds: what `history-size` limits (§5.4).
    pub unpinned: Rc<dyn Fn() -> usize>,
    /// A panel icon can be drawn: the extension's button, or a tray host (§15 item 13).
    pub panel_available: Rc<dyn Fn() -> bool>,
    /// The popup has reported degraded placement since start-up (§15 item 21, DR-09).
    pub placement_degraded: Rc<dyn Fn() -> bool>,
    /// The installed applications, for the picker and the rows that name one.
    pub apps: Rc<dyn Fn() -> Vec<AppEntry>>,
    pub is_gnome: Rc<dyn Fn() -> bool>,
    /// The bridge as the banner settled it, and the versions it reported.
    pub bridge: Rc<dyn Fn() -> BridgeStatus>,
    pub bridge_actions: crate::welcome::WelcomeActions,
    /// Whether text recognition can run; it executes Tesseract, so it is asynchronous and the
    /// work is off the GTK thread.
    pub ocr: Rc<dyn Fn() -> std::pin::Pin<Box<dyn std::future::Future<Output = OcrStatus>>>>,
}

pub struct BridgeStatus {
    pub view: BridgeView,
    pub versions: Option<(u32, String)>,
}

pub use app_picker::{AppEntry, installed_apps};
#[cfg(test)]
pub use appearance::MonitorInfo;
pub use appearance::Monitors;

/// Every page's keys, for the schema-walk test.
#[cfg(test)]
pub const PAGE_KEYS: [(&str, &[&str]); 5] = [
    ("general", general::KEYS),
    ("storage", storage::KEYS),
    ("appearance", appearance::KEYS),
    ("ignore", ignore::KEYS),
    ("advanced", advanced::KEYS),
];

#[cfg(test)]
thread_local! {
    static BOUND: RefCell<std::collections::BTreeSet<String>> = const { RefCell::new(std::collections::BTreeSet::new()) };
}

/// Records that a row now shows `key`, so a test can prove deleting a row is noticed (DR-36).
#[cfg(test)]
pub(crate) fn note_bound(key: &str) {
    BOUND.with(|bound| bound.borrow_mut().insert(key.to_string()));
}

#[cfg(not(test))]
pub(crate) fn note_bound(_key: &str) {}

/// The keys every row built since the last `forget_bound` showed.
#[cfg(test)]
pub(crate) fn take_bound() -> std::collections::BTreeSet<String> {
    BOUND.with(|bound| std::mem::take(&mut *bound.borrow_mut()))
}

thread_local! {
    static OPEN: RefCell<Option<adw::PreferencesDialog>> = const { RefCell::new(None) };
}

/// Registers `app.show-preferences(page)`; `""` opens General. The popup closes as it opens
/// (SCR-NavigationMap).
pub fn install(
    app: &adw::Application,
    settings: gio::Settings,
    environment: Rc<Environment>,
    hide_popup: Rc<dyn Fn()>,
) {
    let action = gio::SimpleAction::new("show-preferences", Some(glib::VariantTy::STRING));
    action.connect_activate(move |_, parameter| {
        let page = parameter.and_then(|value| value.str()).unwrap_or("");
        // Presented while the popup still has the focus, an open dialog is raised with that
        // activation instead of being made anew; from the panel menu the extension raises it (C-076).
        show(&settings, &environment, page);
        hide_popup();
    });
    app.add_action(&action);
}

/// Opens Preferences on `page`, or switches the open one to it: there is only ever one.
pub fn show(
    settings: &gio::Settings,
    environment: &Rc<Environment>,
    page: &str,
) -> adw::PreferencesDialog {
    let page = if PAGE_NAMES.contains(&page) {
        page
    } else {
        PAGE_NAMES[0]
    };
    if let Some(open) = OPEN.with(|open| open.borrow().clone()) {
        open.set_visible_page_name(page);
        open.present(None::<&gtk4::Widget>);
        return open;
    }
    let watch = Watch::default();
    let dialog = adw::PreferencesDialog::new();
    // Unset, the dialog takes its tallest page's height and fills the screen (TASK-3.3.1-R1).
    dialog.set_content_width(CONTENT_WIDTH);
    dialog.set_content_height(CONTENT_HEIGHT);
    dialog.add(&general::page(settings, environment, &watch));
    dialog.add(&storage::page(settings, environment, &watch));
    dialog.add(&appearance::page(settings, environment, &watch));
    dialog.add(&ignore::page(settings, environment, &watch));
    dialog.add(&advanced::page(settings, environment, &watch));
    dialog.set_visible_page_name(page);
    dialog.connect_closed(move |closed| {
        watch.clear();
        // Only this dialog's own registration: a newer one may already stand in its place.
        OPEN.with(|open| {
            let mut open = open.borrow_mut();
            if open.as_ref() == Some(closed) {
                *open = None;
            }
        });
    });
    OPEN.with(|open| *open.borrow_mut() = Some(dialog.clone()));
    dialog.present(None::<&gtk4::Widget>);
    dialog
}

/// The open dialog and a way to close it (tests).
#[cfg(test)]
pub fn open_dialog() -> Option<adw::PreferencesDialog> {
    OPEN.with(|open| open.borrow().clone())
}

/// Closes the open dialog and waits for its `closed`. Before libadwaita 1.9 the closing animation of a
/// headless run can fail to finish: the dialog is then forced off and `closed` is sent here, so its own
/// handler still runs (TASK-4.3.4). On 1.9 a dialog that stays is a failure.
#[cfg(test)]
pub fn close_open() {
    let context = glib::MainContext::default();
    let Some(open) = open_dialog() else { return };
    open.close();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while open_dialog().is_some() && std::time::Instant::now() < deadline {
        while context.iteration(false) {}
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    if open_dialog().is_some() {
        assert!(
            adw::minor_version() < 9,
            "Preferences did not close on libadwaita 1.{}",
            adw::minor_version()
        );
        // libadwaita 1.5 keeps a pointer to the dialog's own window after that window is destroyed.
        if open.root().is_some() {
            open.force_close();
        }
        while context.iteration(false) {}
        if open_dialog().is_some() {
            open.emit_by_name::<()>("closed", &[]);
        }
    }
}

/// The signal handlers and callbacks a dialog installed on longer-lived objects; removed when it
/// closes, so each opening leaves nothing behind.
#[derive(Default)]
pub(crate) struct Watch {
    handlers: RefCell<Vec<(gio::Settings, glib::SignalHandlerId)>>,
    cleanups: RefCell<Vec<Box<dyn FnOnce()>>>,
}

impl Watch {
    /// Runs `f` when `key` changes, whoever changed it.
    pub fn on(&self, settings: &gio::Settings, key: &str, f: impl Fn(&gio::Settings) + 'static) {
        note_bound(key);
        let id = settings.connect_changed(Some(key), move |settings, _| f(settings));
        self.handlers.borrow_mut().push((settings.clone(), id));
    }

    pub fn defer(&self, cleanup: impl FnOnce() + 'static) {
        self.cleanups.borrow_mut().push(Box::new(cleanup));
    }

    /// Runs `f` every `interval` until it returns false or the dialog closes.
    pub fn every(&self, interval: std::time::Duration, f: impl Fn() -> bool + 'static) {
        let source = glib::timeout_add_local(interval, move || {
            if f() {
                glib::ControlFlow::Continue
            } else {
                glib::ControlFlow::Break
            }
        });
        self.cleanups.borrow_mut().push(Box::new(move || {
            // A source that ended by itself is already gone.
            if glib::MainContext::default()
                .find_source_by_id(&source)
                .is_some()
            {
                source.remove();
            }
        }));
    }

    fn clear(&self) {
        for (settings, id) in self.handlers.borrow_mut().drain(..) {
            settings.disconnect(id);
        }
        for cleanup in self.cleanups.borrow_mut().drain(..) {
            cleanup();
        }
    }
}

/// The lists' remove button: Coppy's filled trash, the preview toolbar's delete glyph (C-055).
pub(crate) const REMOVE_ICON: &str = "io.github.smlblr.Coppy-preview-delete-symbolic";

/// The development build is not installed, so the theme does not know Coppy's own glyphs: its
/// `data/icons` joins the search path once (the shipped package installs them).
pub(crate) fn ensure_dev_icons() {
    #[cfg(debug_assertions)]
    {
        use std::sync::Once;
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            if let Some(display) = gtk4::gdk::Display::default() {
                gtk4::IconTheme::for_display(&display)
                    .add_search_path(concat!(env!("CARGO_MANIFEST_DIR"), "/data/icons"));
            }
        });
    }
}

/// Maccy's labels carry its colon (`"Size:"`); the row shows the label without it, whatever the
/// translation's colon is (`:`, `：`, French ` :`) — the msgid keeps Maccy's translations (ADR-016).
pub(crate) fn maccy_label(msgid: &str) -> String {
    without_colon(&gettext(msgid)) // i18n-dynamic: every caller passes a literal or `gettext_noop`
}

/// `maccy_label` for the msgids Maccy translates twice, told apart by its key (ADR-016).
pub(crate) fn maccy_plabel(context: &str, msgid: &str) -> String {
    without_colon(&pgettext(context, msgid)) // i18n-dynamic: every caller passes literals
}

/// Marks a msgid that a table holds and a wrapper translates later, so the extractor finds it.
pub(crate) const fn gettext_noop(msgid: &'static str) -> &'static str {
    msgid
}

fn without_colon(text: &str) -> String {
    text.trim_end()
        .trim_end_matches([':', '：'])
        .trim_end()
        .to_string()
}

/// Every label inside `root`, depth first.
pub(crate) fn descendant_labels(root: &impl IsA<gtk4::Widget>) -> Vec<gtk4::Label> {
    let mut found = Vec::new();
    let mut stack = vec![root.as_ref().clone()];
    while let Some(widget) = stack.pop() {
        if let Ok(label) = widget.clone().downcast::<gtk4::Label>() {
            found.push(label);
        }
        let mut child = widget.first_child();
        while let Some(c) = child {
            child = c.next_sibling();
            stack.push(c);
        }
    }
    found
}

pub(crate) fn page_named(name: &str, title: &str, icon: &str) -> adw::PreferencesPage {
    adw::PreferencesPage::builder()
        .name(name)
        .title(title)
        .icon_name(icon)
        .build()
}

pub(crate) fn switch_row(
    settings: &gio::Settings,
    key: &str,
    title: &str,
    subtitle: Option<&str>,
) -> adw::SwitchRow {
    let row = adw::SwitchRow::builder().title(title).build();
    if let Some(subtitle) = subtitle {
        row.set_subtitle(subtitle);
    }
    note_bound(key);
    settings.bind(key, &row, "active").build();
    row
}

/// A spin row that keeps its value when the text is blank, no number, or below `min`: GTK reads those
/// as 0 and takes `min`, and a `history-size` of 1 deletes the history at the next copy (C-090).
pub(crate) fn number_row(min: f64, max: f64, step: f64) -> adw::SpinRow {
    let row = adw::SpinRow::with_range(min, max, step);
    row.connect_input(move |row| {
        let typed = row.text().parse::<f64>().ok();
        // The text, not the returned value: libadwaita 1.5.0 drops what this handler returns (C-107).
        if !typed.is_some_and(|value| value.is_finite() && value >= min) {
            row.set_text(&row.value().to_string());
        }
        None
    });
    row
}

/// The position of `value` among a key's fixed values.
pub(crate) fn choice_index(values: &[&str], value: &str) -> Option<usize> {
    values.iter().position(|candidate| *candidate == value)
}

/// A combo row over a fixed index ↔ value table. Neither direction writes back what it just
/// mirrored (the value is compared first), and an unknown stored value selects the first entry
/// without touching the key.
/// Characters beyond which a combo row shows its value under the title.
const LONG_CHOICE: usize = 24;

pub(crate) fn choice_row(
    settings: &gio::Settings,
    watch: &Watch,
    key: &'static str,
    title: &str,
    labels: &[String],
    values: &'static [&'static str],
) -> adw::ComboRow {
    note_bound(key);
    let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
    let row = adw::ComboRow::builder()
        .title(title)
        .model(&gtk4::StringList::new(&labels))
        // A value the right-hand slot would cut ("Zeitpunkt des letzten Eintrags") goes under the
        // title, where it wraps (TASK-3.4.3).
        .use_subtitle(
            labels
                .iter()
                .any(|label| label.chars().count() > LONG_CHOICE),
        )
        .build();
    let selected =
        |settings: &gio::Settings| choice_index(values, &settings.string(key)).unwrap_or(0) as u32;
    row.set_selected(selected(settings));
    {
        let settings = settings.clone();
        row.connect_selected_notify(move |row| {
            let Some(value) = values.get(row.selected() as usize) else {
                return;
            };
            if settings.string(key) != *value {
                let _ = settings.set_string(key, value);
            }
        });
    }
    let weak = row.downgrade();
    watch.on(settings, key, move |settings| {
        if let Some(row) = weak.upgrade() {
            let wanted = selected(settings);
            if row.selected() != wanted {
                row.set_selected(wanted);
            }
        }
    });
    row
}

#[cfg(test)]
mod tests {
    use super::choice_index;

    #[test]
    fn a_choice_table_finds_each_value_and_only_those() {
        let values = ["exact", "fuzzy", "regexp", "mixed"];
        for (index, value) in values.iter().enumerate() {
            assert_eq!(choice_index(&values, value), Some(index));
        }
        assert_eq!(choice_index(&values, "regex"), None);
    }
}
