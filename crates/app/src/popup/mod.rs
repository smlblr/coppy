//! The SCR-01 Popup Controller: window, layout, search, list and footer (TASK-2.3.2).

pub mod footer;
pub mod list;
pub mod row;
pub mod search;
pub mod settings;
#[cfg(test)]
pub mod ui_tests;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use gettextrs::{gettext, ngettext};
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use linuxxy_core::order::PinTo;
use linuxxy_desktop::gnome::popup::GnomePopup;
use linuxxy_desktop::popup::{PopupBackend, PresentOutcome};
use linuxxy_desktop::store_worker::Snapshot;
use tracing::{info, warn};

use self::footer::FooterWidget;
use self::list::{RowObject, SelectionTarget, create_row_factory, decide_initial_selection};
use self::search::SearchController;
use self::settings::PopupSettings;

pub const POPUP_TITLE: &str = "linuxxy-popup";
pub const MIN_POPUP_WIDTH: i32 = 200;
#[allow(dead_code)]
pub const DEFAULT_POPUP_WIDTH: i32 = 450;
#[allow(dead_code)]
pub const DEFAULT_POPUP_HEIGHT: i32 = 800;

/// Shared state of the popup window.
struct PopupState {
    window: adw::ApplicationWindow,
    search_entry: gtk4::SearchEntry,
    #[allow(dead_code)]
    banner: adw::Banner,
    pins_box: gtk4::Box,
    #[allow(dead_code)]
    pins_list_view: gtk4::ListView,
    pins_store: gio::ListStore,
    pins_divider: gtk4::Separator,
    #[allow(dead_code)]
    history_scrolled: gtk4::ScrolledWindow,
    history_list_view: gtk4::ListView,
    history_store: gio::ListStore,
    footer_divider: gtk4::Separator,
    footer: FooterWidget,
    header_box: gtk4::Box,
    title_label: gtk4::Label,
    search_controller: SearchController,
    current_snapshot: Option<Arc<Snapshot>>,
    current_settings: PopupSettings,
    selected_target: SelectionTarget,
    all_row_objects: Vec<RowObject>,
    dialog_open: bool,
    was_active: bool,
    pin_to: PinTo,
}

#[derive(Clone)]
pub struct PopupController(Rc<RefCell<PopupState>>);

impl PopupController {
    pub fn new(app: &adw::Application, gsettings: &gio::Settings) -> Self {
        let current_settings = PopupSettings::from_settings(gsettings);

        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title(POPUP_TITLE)
            .decorated(false)
            .default_width(current_settings.window_size.0.max(MIN_POPUP_WIDTH))
            .default_height(current_settings.window_size.1)
            .css_classes(["popup-window"])
            .build();

        window.set_accessible_role(gtk4::AccessibleRole::Dialog);

        let main_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(5)
            .css_classes(["popup-content"])
            .margin_top(5)
            .margin_bottom(5)
            .margin_start(5)
            .margin_end(5)
            .build();

        // 1. Header row: Title (Linuxxy) -> Search field -> Preview toggle
        let header_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(5)
            .height_request(24)
            .css_classes(["header-row"])
            .margin_start(10)
            .margin_end(5)
            .build();

        let title_label = gtk4::Label::builder()
            .label("Linuxxy")
            .css_classes(["header-title", "popup-title", "on-surface-dim"])
            .xalign(0.0)
            .build();
        header_box.append(&title_label);

        let search_entry = gtk4::SearchEntry::builder()
            .hexpand(true)
            .placeholder_text(gettext("Search …"))
            .css_classes(["search-field"])
            .build();
        search_entry.set_key_capture_widget(Some(&window));
        header_box.append(&search_entry);

        let preview_toggle = gtk4::Button::builder()
            .icon_name("sidebar-show-right-symbolic")
            .css_classes(["header-icon-button"])
            .width_request(24)
            .height_request(24)
            .tooltip_text(gettext("Toggle preview"))
            .build();
        header_box.append(&preview_toggle);

        main_box.append(&header_box);

        // 2. Banner slot (SCR-01 reserved)
        let banner = adw::Banner::builder()
            .revealed(false)
            .css_classes(["banner-slot"])
            .build();
        main_box.append(&banner);

        // 3. Pins section
        let pins_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .css_classes(["pins-section"])
            .visible(false)
            .build();

        let pins_store = gio::ListStore::new::<RowObject>();
        let pins_factory = create_row_factory(
            current_settings.highlight_match,
            None,
            None,
            current_settings.show_application_icons,
        );
        let pins_list_view = gtk4::ListView::new(
            Some(gtk4::NoSelection::new(Some(pins_store.clone()))),
            Some(pins_factory),
        );
        pins_list_view.set_focusable(false);
        pins_box.append(&pins_list_view);

        let pins_divider = gtk4::Separator::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .css_classes(["divider"])
            .margin_top(8)
            .margin_bottom(8)
            .margin_start(6)
            .margin_end(6)
            .visible(false)
            .build();

        main_box.append(&pins_box);
        main_box.append(&pins_divider);

        // 4. History list section (scrollable)
        let history_store = gio::ListStore::new::<RowObject>();
        let history_factory = create_row_factory(
            current_settings.highlight_match,
            None,
            None,
            current_settings.show_application_icons,
        );
        let history_list_view = gtk4::ListView::new(
            Some(gtk4::NoSelection::new(Some(history_store.clone()))),
            Some(history_factory),
        );
        history_list_view.set_focusable(false);

        let history_scrolled = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .vexpand(true)
            .child(&history_list_view)
            .build();
        main_box.append(&history_scrolled);

        // 5. Footer divider
        let footer_divider = gtk4::Separator::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .css_classes(["divider"])
            .margin_top(8)
            .margin_bottom(8)
            .margin_start(6)
            .margin_end(6)
            .build();
        main_box.append(&footer_divider);

        // 6. Footer
        let footer = FooterWidget::new();
        main_box.append(&footer.container);

        window.set_content(Some(&main_box));

        let search_controller = SearchController::new();

        let state = Rc::new(RefCell::new(PopupState {
            window: window.clone(),
            search_entry: search_entry.clone(),
            banner,
            pins_box,
            pins_list_view,
            pins_store,
            pins_divider,
            history_scrolled,
            history_list_view,
            history_store,
            footer_divider,
            footer,
            header_box,
            title_label,
            search_controller,
            current_snapshot: None,
            current_settings,
            selected_target: SelectionTarget::None,
            all_row_objects: Vec::new(),
            dialog_open: false,
            was_active: false,
            pin_to: PinTo::Top,
        }));

        let controller = Self(state);

        // Connect focus-loss hide
        let c_active = controller.clone();
        window.connect_is_active_notify(move |win| {
            let active = win.is_active();
            let mut s = c_active.0.borrow_mut();
            if active {
                s.was_active = true;
            } else if s.was_active && !s.dialog_open {
                // Focus loss closes popup (SCR-01, §5.9)
                win.set_visible(false);
                s.was_active = false;
            }
        });

        // Connect search text changed
        let c_search = controller.clone();
        search_entry.connect_search_changed(move |entry| {
            let text = entry.text().to_string();
            c_search.on_search_text_changed(text);
        });

        // Listen for search results from the background search thread
        let c_res = controller.clone();
        let result_rx = controller.0.borrow().search_controller.result_receiver();
        let ctx = glib::MainContext::ref_thread_default();
        ctx.spawn_local(async move {
            while let Ok(results) = result_rx.recv().await {
                c_res.apply_search_results(results);
            }
        });

        controller
    }

    pub fn window(&self) -> adw::ApplicationWindow {
        self.0.borrow().window.clone()
    }

    pub fn set_snapshot(&self, snapshot: Arc<Snapshot>) {
        let mut s = self.0.borrow_mut();
        s.current_snapshot = Some(snapshot.clone());

        // Rebuild or reuse row objects
        let show_swatch = s.current_settings.show_hex_color_swatch;
        s.all_row_objects = snapshot
            .rows
            .iter()
            .map(|row| {
                let pin_char = row
                    .pin
                    .as_deref()
                    .and_then(|p| p.chars().next())
                    .filter(|c| !c.is_whitespace());
                RowObject::new(row, pin_char, show_swatch)
            })
            .collect();

        drop(s);
        self.refresh_list();
    }

    pub fn on_search_text_changed(&self, query: String) {
        let (snapshot, mode) = {
            let s = self.0.borrow();
            let Some(snapshot) = s.current_snapshot.clone() else {
                return;
            };
            let mode = s.current_settings.search_mode;

            // Apply visibility for during-search
            if s.current_settings.search_visibility == settings::SearchVisibility::DuringSearch {
                s.header_box.set_visible(!query.is_empty());
            }
            (snapshot, mode)
        };

        let instant = self
            .0
            .borrow_mut()
            .search_controller
            .schedule_search(query, mode, snapshot);

        if let Some(instant_results) = instant {
            self.apply_search_results(instant_results);
        }
    }

    pub fn apply_search_results(&self, results: search::SearchResults) {
        let mut s = self.0.borrow_mut();
        if !s.search_controller.should_apply(results.generation) {
            return;
        }

        let is_empty_query = results.query.trim().is_empty();
        let hit_map: std::collections::HashMap<i64, &linuxxy_core::search::SearchHit> =
            results.hits.iter().map(|h| (h.id, h)).collect();

        // Separate pinned and unpinned matches
        let mut pin_rows: Vec<RowObject> = Vec::new();
        let mut history_rows: Vec<RowObject> = Vec::new();

        for obj in &s.all_row_objects {
            if let Some(hit) = hit_map.get(&obj.id()) {
                obj.set_ranges(hit.ranges.clone());
                if obj.is_pinned() {
                    pin_rows.push(obj.clone());
                } else {
                    history_rows.push(obj.clone());
                }
            }
        }

        // Assign 1..=9 digits to visible unpinned rows (§5.5)
        for (i, row) in history_rows.iter().enumerate() {
            if i < 9 {
                let digit = char::from_digit((i + 1) as u32, 10);
                row.set_key_hint_digit(digit);
            } else {
                row.set_key_hint_digit(None);
            }
        }

        // Splice into ListStores
        s.pins_store.remove_all();
        for row in &pin_rows {
            s.pins_store.append(row);
        }

        s.history_store.remove_all();
        for row in &history_rows {
            s.history_store.append(row);
        }

        // Visibility of pins and divider
        let has_pins = !pin_rows.is_empty();
        s.pins_box.set_visible(has_pins);
        s.pins_divider.set_visible(has_pins);

        let hit_count = pin_rows.len() + history_rows.len();

        // Initial selection according to C-021
        let initial_sel =
            decide_initial_selection(is_empty_query, pin_rows.len(), history_rows.len(), s.pin_to);
        s.selected_target = initial_sel;

        drop(s);
        self.apply_selection_target(initial_sel);

        // Result announcement (§13 item 3)
        let announcement = ngettext("{} result", "{} results", hit_count as u32)
            .replace("{}", &hit_count.to_string());
        self.0
            .borrow()
            .history_list_view
            .announce(&announcement, gtk4::AccessibleAnnouncementPriority::Medium);

        self.update_window_height();
    }

    pub fn refresh_list(&self) {
        let text = self.0.borrow().search_entry.text().to_string();
        self.on_search_text_changed(text);
    }

    pub fn apply_selection_target(&self, target: SelectionTarget) {
        let s = self.0.borrow();

        // Clear selection flags on all visible rows
        for i in 0..s.pins_store.n_items() {
            if let Some(row) = s.pins_store.item(i).and_downcast::<RowObject>() {
                row.set_selected(target == SelectionTarget::Pin(i as usize));
            }
        }

        for i in 0..s.history_store.n_items() {
            if let Some(row) = s.history_store.item(i).and_downcast::<RowObject>() {
                let is_sel = target == SelectionTarget::History(i as usize);
                row.set_selected(is_sel);
                if is_sel {
                    s.history_list_view
                        .scroll_to(i, gtk4::ListScrollFlags::FOCUS, None);
                }
            }
        }

        // Footer selection
        match target {
            SelectionTarget::Footer(idx) => s.footer.set_selected_index(Some(idx)),
            _ => s.footer.set_selected_index(None),
        }
    }

    pub fn update_window_height(&self) {
        let s = self.0.borrow();
        let total_items = s.pins_store.n_items() + s.history_store.n_items();

        // Calculate clamped content height
        let base_h = 50 + 24 * (total_items as i32).min(30) + 120;
        let clamped_h = base_h.clamp(150, s.current_settings.window_size.1);
        s.window
            .set_default_size(s.current_settings.window_size.0, clamped_h);
    }

    /// Presents the popup window according to the opening sequence (TASK-2.3.2).
    ///
    /// The window is presented first, then `backend.present()` is awaited concurrently.
    pub async fn open(&self, backend: Option<&GnomePopup>, gsettings: &gio::Settings) {
        let settings = PopupSettings::from_settings(gsettings);

        {
            let mut s = self.0.borrow_mut();
            s.current_settings = settings.clone();

            // Apply settings visibility
            s.title_label.set_visible(settings.show_title);
            s.footer.container.set_visible(settings.show_footer);
            s.footer_divider.set_visible(settings.show_footer);

            match settings.search_visibility {
                settings::SearchVisibility::Always => {
                    s.header_box.set_visible(settings.show_search);
                }
                settings::SearchVisibility::DuringSearch => {
                    s.header_box.set_visible(!s.search_entry.text().is_empty());
                }
            }

            // Clear search text on opening
            s.search_entry.set_text("");
            s.window
                .set_default_size(settings.window_size.0, settings.window_size.1);
        }

        self.refresh_list();

        let window = self.window();
        window.present();

        if let Some(b) = backend {
            let req = settings.present_request;
            let outcome = b.present(&req).await;
            match outcome {
                PresentOutcome::Placed => {}
                PresentOutcome::Degraded => {
                    info!("popup placement degraded; Mutter placed window");
                }
                PresentOutcome::NoWindow => {
                    warn!("popup placement failed: no window found");
                }
                PresentOutcome::Failed => {
                    warn!("popup placement failed: bridge error");
                }
            }
        }
    }

    #[allow(dead_code)]
    pub fn hide(&self) {
        self.0.borrow().window.set_visible(false);
    }

    #[allow(dead_code)]
    pub fn set_pin_to(&self, pin_to: PinTo) {
        self.0.borrow_mut().pin_to = pin_to;
        self.refresh_list();
    }
}
