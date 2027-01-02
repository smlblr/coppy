//! The SCR-01 Popup Controller: window, layout, search, list, footer, keyboard navigation and selection (TASK-2.3.2, TASK-2.3.3, TASK-2.3.4).

pub mod banner_view;
pub mod clear;
pub mod editor;
pub mod footer;
pub mod header;
pub mod keys;
#[cfg(feature = "kde")]
pub mod layer;
pub mod list;
#[cfg(test)]
mod loop_tests;
pub mod preview;
pub mod row;
pub mod search;
pub mod select;
pub mod settings;
#[cfg(feature = "kde")]
mod shadow;
mod steady;
#[cfg(test)]
pub mod ui_tests;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use coppy_core::order::PinTo;
use coppy_core::select::{Modifiers, write_back_offer};
use coppy_desktop::gnome::popup::GnomePopup;
use coppy_desktop::popup::{
    Combo, FocusToken, Grab, OwnFrame, PasteDelivery, PasteOutcome, PopupBackend, PopupPosition,
    PresentOutcome, PresentRequest, Released, SlideOutcome, Target, choose_combo,
};
use coppy_desktop::store_worker::{Snapshot, StoreReaderHandle, StoreWorkerHandle};
use gettextrs::{gettext, ngettext};
use gtk4::gdk;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use tracing::{info, warn};

use self::banner_view::{BannerActions, BannerView};
use self::footer::{FooterItemId, FooterWidget};
use self::keys::{CycleOutcome, KeyAction, KeyConfig, ShortcutCycleMachine, classify_key};
use self::list::{
    RowCallbacks, RowContext, RowObject, SelectionTarget, create_row_factory,
    decide_initial_selection,
};
use self::preview::{
    DeltaAccumulator, PreviewSide, PreviewWidget, clamp_preview_width, decide_side,
    predicted_preview_side, preview_width_bound,
};
use self::search::SearchController;
use self::select::{
    CoppyContentProvider, SelectionDecision, decide_paste_delivery, decide_selection,
    send_paste_failed_notification,
};
use self::settings::PopupSettings;
use self::steady::SteadyDrag;

/// Fixed window title matched by the GNOME Shell bridge extension; never translated (PROJECT-PLAN §5.9).
pub const POPUP_TITLE: &str = "coppy-popup";
pub const MIN_POPUP_WIDTH: i32 = 200;

/// The list column's margin on each side: the window at rest is the column plus both (C-079).
const LIST_MARGIN: i32 = 5;

/// The width the window really has at rest. Asked for less, a window the shell has already widened
/// shrinks by the difference and grows back as the pane fills (the list shifted 10 px, C-079).
fn rest_width(window_size_width: i32) -> i32 {
    window_size_width.max(MIN_POPUP_WIDTH) + 2 * LIST_MARGIN
}
/// libadwaita's dialogs lay out at 360 px; a narrower popup widens while one is open (C-034).
pub const DIALOG_MIN_WIDTH: i32 = 360;
#[allow(dead_code)]
pub const DEFAULT_POPUP_WIDTH: i32 = 450;
#[allow(dead_code)]
pub const DEFAULT_POPUP_HEIGHT: i32 = 800;

pub type AsyncPresentFn = Rc<
    dyn Fn(&PresentRequest) -> std::pin::Pin<Box<dyn std::future::Future<Output = PresentOutcome>>>,
>;
pub type AsyncPasteFn = Rc<
    dyn Fn(&Target, Combo) -> std::pin::Pin<Box<dyn std::future::Future<Output = PasteOutcome>>>,
>;
pub type AsyncSlideFn =
    Rc<dyn Fn(i32) -> std::pin::Pin<Box<dyn std::future::Future<Output = SlideOutcome>>>>;
pub type AsyncWorkAreasFn = Rc<
    dyn Fn() -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Option<Vec<preview::MonitorRect>>>>,
    >,
>;
pub type NotificationSink = Rc<dyn Fn(&str, &str)>;

pub type EmptyClipboardFn =
    Rc<dyn Fn() -> std::pin::Pin<Box<dyn std::future::Future<Output = bool>>>>;

#[derive(Clone)]
pub struct BackendInvoker {
    pub present: AsyncPresentFn,
    /// Called before the popup closes, awaited after (C-113).
    pub paste: AsyncPasteFn,
    pub slide: AsyncSlideFn,
    /// The desktop's work areas, for the preview side's prediction (TASK-5.1.1); `None` reads none.
    pub work_areas: Option<AsyncWorkAreasFn>,
}

impl BackendInvoker {
    #[cfg(feature = "kde")]
    pub fn from_kde(p: coppy_desktop::kde::popup::KdePopup) -> Self {
        Self {
            present: {
                let p = p.clone();
                Rc::new(move |req| {
                    let (p, req) = (p.clone(), req.clone());
                    Box::pin(async move { p.present(&req).await })
                })
            },
            paste: {
                let p = p.clone();
                Rc::new(move |target, combo| Box::pin(p.paste_on_return(target, combo)))
            },
            slide: Rc::new(move |extra_width| {
                let p = p.clone();
                Box::pin(async move { p.slide(extra_width).await })
            }),
            work_areas: None,
        }
    }

    pub fn from_gnome(p: GnomePopup) -> Self {
        Self {
            present: {
                let p = p.clone();
                Rc::new(move |req| {
                    let p = p.clone();
                    let req = req.clone();
                    Box::pin(async move { p.present(&req).await })
                })
            },
            paste: {
                let p = p.clone();
                Rc::new(move |target, combo| {
                    let p = p.clone();
                    let target = target.clone();
                    Box::pin(async move { p.paste(&target, combo).await })
                })
            },
            slide: {
                let p = p.clone();
                Rc::new(move |extra_width| {
                    let p = p.clone();
                    Box::pin(async move { p.slide(extra_width).await })
                })
            },
            work_areas: {
                let p = p.clone();
                Some(Rc::new(move || {
                    let p = p.clone();
                    Box::pin(async move { p.work_areas().await })
                }))
            },
        }
    }
}

/// A row's `height_request` (DESIGN-LAYOUT → Row), the estimate before any row is measured.
const ROW_MIN_HEIGHT: i32 = list::ROW_HEIGHT;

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
    preview_toggle: gtk4::Button,
    content_box: gtk4::Box,
    list_column_box: gtk4::Box,
    /// Holds the list at the width it had when the pane opened: a box beside the pane takes its
    /// natural width, which is wider than the 200 px floor (DR-36 item 8).
    list_clamp: adw::Clamp,
    preview_divider: gtk4::Separator,
    preview: PreviewWidget,
    preview_side: Cell<PreviewSide>,
    preview_open: Cell<bool>,
    /// What the window gains while the pane is open: `preview-width` plus the divider.
    preview_extra: Cell<i32>,
    /// No extension answered the slide: the window follows the pane's width itself.
    preview_client_resize: Cell<bool>,
    /// The pane's width when the current drag or key sequence began.
    resize_start: Cell<i32>,
    /// The frame change a resize owes the shell, sent once per frame (TASK-2.3.4-R4).
    resize_pending: DeltaAccumulator,
    resize_tick_queued: Cell<bool>,
    /// The pane was resized since `preview-width` was last written.
    resize_dirty: Cell<bool>,
    /// `toggle-preview-shortcut` as GTK labels it, for the header toggle's tooltip.
    preview_toggle_key: String,
    /// The pane is sliding out and the window is still wide.
    preview_closing: Cell<bool>,
    /// The shell has widened the frame for the pane and not yet narrowed it: the window's own
    /// width must follow, or a left-side frame is shrunk from its right edge (TASK-2.3.4-R6).
    preview_wide: Cell<bool>,
    /// The close is narrowing the frame; an opening now would widen the old frame again, so it
    /// waits for the close to finish.
    preview_settling: Cell<bool>,
    preview_reopen: Cell<bool>,
    /// The pointer the shortcut event carried, for the next opening only (C-078).
    pointer_hint: Cell<Option<(i32, i32)>>,
    /// The pointer of the opening in progress.
    open_pointer: Cell<Option<(i32, i32)>>,
    /// Read from the backend at each opening; empty until it answers (TASK-5.1.1).
    work_areas: Vec<preview::MonitorRect>,
    /// The side the pane was laid out on when the window grew, before the bridge answered (C-078).
    preview_early_side: Cell<Option<PreviewSide>>,
    preview_grow_tick: RefCell<Option<gtk4::TickCallbackId>>,
    /// The pane closed because no row is selected (a search with no results); the next selected
    /// row opens it again.
    preview_parked: Cell<bool>,
    /// A moved pin keeps the selection once the next results land (TASK-2.3.2-R8).
    pending_pin_select: Cell<Option<i64>>,
    /// Set when the image height changes; the next fill binds every row again (TASK-3.3.3-R1).
    rows_need_rebind: bool,
    /// A pin is being dragged: the drag takes focus, which must not close the popup (R8).
    pin_dragging: Cell<bool>,
    /// The compositor is moving the window; its grab takes the keyboard (MC-81).
    window_moving: Cell<bool>,
    /// The keyboard is on its way back from a closed menu (C-109).
    menu_returning: Cell<bool>,
    search_controller: SearchController,
    banner_view: Option<BannerView>,
    current_snapshot: Option<Arc<Snapshot>>,
    current_settings: PopupSettings,
    selected_target: SelectionTarget,
    all_row_objects: Vec<RowObject>,
    /// How many times `set_snapshot` rebuilt the rows (tests read it).
    rebuilds: usize,
    dialog_open: bool,
    was_active: bool,
    pin_to: PinTo,
    row_ctx: Rc<RowContext>,
    app: Option<adw::Application>,
    backend: Option<BackendInvoker>,
    /// The desktop's backend for an opening that brings none; GNOME's always does.
    home_backend: Option<BackendInvoker>,
    /// Set where the app places, moves and resizes the popup itself (KDE, C-104).
    own_frame: Option<Rc<dyn OwnFrame>>,
    empty_clipboard: Option<EmptyClipboardFn>,
    /// The height the empty viewport asks for; the popup stays this far under `window-size.1`.
    empty_viewport: Cell<i32>,
    target: Target,
    worker: Option<StoreWorkerHandle>,
    reader: Option<StoreReaderHandle>,
    key_config: KeyConfig,
    cycle_machine: ShortcutCycleMachine,
    is_composing: Rc<Cell<bool>>,
    keyboard_navigating: Rc<Cell<bool>>,
    notification_sink: Option<NotificationSink>,
    gsettings: gio::Settings,
    /// Set once the bridge answered `Degraded`: placement modes act as `center` (§15 item 21).
    placement_degraded: bool,
}

#[derive(Clone)]
pub struct PopupController(Rc<RefCell<PopupState>>);

/// Which way the pointer travels to widen a pane on `side`.
fn side_sign(side: PreviewSide) -> i32 {
    match side {
        PreviewSide::Right => 1,
        PreviewSide::Left => -1,
    }
}

/// Shows the selected row in the pane and slides it in.
/// Puts the divider and the pane on `side` of the list and shows the selected item in it.
fn lay_out_preview(s: &PopupState, side: PreviewSide) {
    s.preview_side.set(side);
    s.preview.set_transition_side(side);
    s.content_box.set_halign(match side {
        PreviewSide::Right => gtk4::Align::Start,
        PreviewSide::Left => gtk4::Align::End,
    });
    s.preview_divider.set_visible(true);
    match side {
        PreviewSide::Right => {
            s.content_box
                .reorder_child_after(&s.list_clamp, None::<&gtk4::Widget>);
            s.content_box
                .reorder_child_after(&s.preview_divider, Some(&s.list_clamp));
            s.content_box
                .reorder_child_after(s.preview.revealer(), Some(&s.preview_divider));
        }
        PreviewSide::Left => {
            s.content_box
                .reorder_child_after(s.preview.revealer(), None::<&gtk4::Widget>);
            s.content_box
                .reorder_child_after(&s.preview_divider, Some(s.preview.revealer()));
            s.content_box
                .reorder_child_after(&s.list_clamp, Some(&s.preview_divider));
        }
    }
    show_selected_in_preview(s);
}

/// The logical geometry of every monitor, in the shell's order.
fn monitor_rects(window: &adw::ApplicationWindow) -> Vec<preview::MonitorRect> {
    let monitors = gtk4::prelude::WidgetExt::display(window).monitors();
    (0..monitors.n_items())
        .filter_map(|i| monitors.item(i).and_downcast::<gdk::Monitor>())
        .map(|monitor| monitor.geometry())
        .map(|g| (g.x(), g.y(), g.width(), g.height()))
        .collect()
}

#[cfg(test)]
thread_local! {
    /// The headless shell keeps the popup focused; tests stand in for another app taking it.
    pub(super) static FORCE_INACTIVE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn window_is_active(window: &gtk4::Window) -> bool {
    #[cfg(test)]
    if FORCE_INACTIVE.with(|f| f.get()) {
        return false;
    }
    window.is_active()
}

/// How long the keyboard may take to come back from a closed menu (C-109).
const MENU_RETURN: Duration = Duration::from_millis(250);

const MENU_FOCUS_WATCH: &str = "coppy-menu-focus-watch";

/// One watch per open menu: a second focus loss while it is open adds nothing.
fn menu_is_watched(menu: &gtk4::Popover) -> bool {
    let controllers = menu.observe_controllers();
    (0..controllers.n_items()).any(|i| {
        controllers
            .item(i)
            .and_downcast::<gtk4::EventController>()
            .is_some_and(|c| c.name().as_deref() == Some(MENU_FOCUS_WATCH))
    })
}

/// A popover shown inside `widget`, such as a selectable text's context menu.
fn open_popover(widget: &gtk4::Widget) -> Option<gtk4::Popover> {
    if let Some(popover) = widget.downcast_ref::<gtk4::Popover>() {
        if popover.is_mapped() {
            return Some(popover.clone());
        }
    }
    let mut child = widget.first_child();
    while let Some(current) = child {
        if let Some(found) = open_popover(&current) {
            return Some(found);
        }
        child = current.next_sibling();
    }
    None
}

fn show_selected_in_preview(s: &PopupState) {
    let current_item = match s.selected_target {
        SelectionTarget::Pin(idx) => s
            .pins_store
            .item(idx as u32)
            .and_downcast::<RowObject>()
            .map(|r| r.id()),
        SelectionTarget::History(idx) => s
            .history_store
            .item(idx as u32)
            .and_downcast::<RowObject>()
            .map(|r| r.id()),
        _ => None,
    };
    let summary = current_item.and_then(|id| {
        s.current_snapshot
            .as_ref()
            .and_then(|snap| snap.rows.iter().find(|r| r.id == id).cloned())
    });
    s.preview
        .update_content(summary.as_ref(), s.reader.as_ref());
    s.preview.reveal(true);
}

/// Maccy's header help: "Press Ctrl+Space to show/hide preview." (`HeaderView.swift:33`).
fn update_toggle_tooltip(s: &PopupState) {
    let template = if s.preview_open.get() {
        gettext("Press {previewKey} to hide preview.")
    } else {
        gettext("Press {previewKey} to show preview.")
    };
    s.preview_toggle
        .set_tooltip_text(Some(&self::preview::shortcut_tooltip(
            &template,
            "{previewKey}",
            &s.preview_toggle_key,
        )));
}

/// A symbol pin key that needs Shift on this layout (`;` is Shift+, on Turkish Q) is still its
/// key: the Shift that produced it is no part of the chord (C-051, TASK-2.1.3-R1).
fn chord_modifiers(
    controller: &gtk4::EventControllerKey,
    keyval: gdk::Key,
    state: gdk::ModifierType,
) -> gdk::ModifierType {
    let is_symbol = keyval
        .to_unicode()
        .is_some_and(|ch| coppy_core::order::PIN_SYMBOLS.contains(&ch));
    let consumed = controller
        .current_event()
        .and_then(|event| event.downcast::<gdk::KeyEvent>().ok())
        .map(|event| event.consumed_modifiers())
        .unwrap_or_else(gdk::ModifierType::empty);
    if is_symbol {
        state & !(consumed & gdk::ModifierType::SHIFT_MASK)
    } else {
        state
    }
}

/// SCR-02's *Copy text*: plain text on the clipboard while the popup has focus (TASK-3.1.4).
fn copy_to_clipboard(text: &str) {
    if let Some(display) = gtk4::gdk::Display::default() {
        let provider = gtk4::gdk::ContentProvider::for_value(&gtk4::glib::Value::from(text));
        let _ = display.clipboard().set_content(Some(&provider));
    }
}

/// Offers item `id` on the clipboard as a selection does; false when it cannot be loaded.
async fn write_back(reader: &StoreReaderHandle, id: i64, plain: bool) -> bool {
    let Ok(Some(item)) = reader.load_item(id, false).await else {
        return false;
    };
    let offer = write_back_offer(&item, plain);
    let types: Vec<&str> = offer.iter().map(|e| e.mime_type.as_str()).collect();
    info!(id, ?types, "write-back offered");
    let hashes = item
        .contents
        .iter()
        .map(|c| (c.mime_type.clone(), c.hash))
        .collect();
    let provider =
        CoppyContentProvider::new(offer, Some(id), Some(reader.clone())).with_hashes(hashes);
    if let Some(display) = gdk::Display::default() {
        let _ = display.clipboard().set_content(Some(&provider));
    }
    true
}

/// A drag on `widget` that no child claims moves the window, as `GtkWindowHandle`'s does; the
/// handle's double click (maximize) and right click (window menu) are a titlebar's, not a popup's.
fn move_by_background(widget: &gtk4::Box, popup: Rc<RefCell<Option<PopupController>>>) {
    let drag = gtk4::GestureDrag::builder()
        .button(gdk::BUTTON_PRIMARY)
        .build();
    let popup_for_end = popup.clone();
    let moving_own_frame = Rc::new(Cell::new(false));
    let moving_for_end = moving_own_frame.clone();
    drag.connect_drag_end(move |_, _, _| {
        if moving_for_end.replace(false) {
            if let Some(popup) = popup_for_end.borrow().as_ref() {
                popup.release_frame();
            }
        }
    });
    drag.connect_drag_update(move |gesture, dx, dy| {
        let (Some(widget), Some(popup)) = (gesture.widget(), popup.borrow().clone()) else {
            return;
        };
        if moving_own_frame.get() {
            if let Some(point) = gesture.point(gesture.current_sequence().as_ref()) {
                popup.drag_frame(point);
            }
            return;
        }
        if !widget.drag_check_threshold(0, 0, dx as i32, dy as i32) {
            return;
        }
        if popup.0.borrow().own_frame.is_some() {
            if let Some(start) = gesture.start_point() {
                gesture.set_state(gtk4::EventSequenceState::Claimed);
                moving_own_frame.set(true);
                popup.grab_frame(Grab::Move, start);
            }
            return;
        }
        gesture.set_state(gtk4::EventSequenceState::Claimed);
        let (Some((x, y)), Some(native), Some(device)) =
            (gesture.start_point(), widget.native(), gesture.device())
        else {
            return;
        };
        let start = widget
            .compute_point(&native, &gtk4::graphene::Point::new(x as f32, y as f32))
            .unwrap_or_else(|| gtk4::graphene::Point::new(x as f32, y as f32));
        let (surface_x, surface_y) = native.surface_transform();
        if let Some(toplevel) = native.surface().and_downcast::<gdk::Toplevel>() {
            popup.on_window_move(true);
            toplevel.begin_move(
                &device,
                gesture.current_button() as i32,
                f64::from(start.x()) + surface_x,
                f64::from(start.y()) + surface_y,
                gesture.current_event_time(),
            );
        }
        gesture.reset();
    });
    widget.add_controller(drag);
}

/// No width cap on the list: the largest a window can offer.
const UNCLAMPED: i32 = 100_000;

/// The pane is gone: the list follows the window again (TASK-2.3.4-R6).
fn release_list_width(s: &PopupState) {
    s.preview_divider.set_visible(false);
    s.list_clamp.set_maximum_size(UNCLAMPED);
    s.list_clamp.set_tightening_threshold(UNCLAMPED);
    s.list_clamp.set_hexpand_set(false);
    s.content_box.set_halign(gtk4::Align::Fill);
}

impl PopupController {
    pub fn new(app: &adw::Application, gsettings: &gio::Settings) -> Self {
        let current_settings = PopupSettings::from_settings(gsettings);

        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title(POPUP_TITLE)
            .default_width(rest_width(current_settings.window_size.0))
            .default_height(current_settings.window_size.1)
            .build();
        // Added, not set: setting the list drops GTK's `csd` class, and with it the platform's
        // shadow (DESIGN-ELEVATION.md; TASK-2.3.2-R7).
        window.add_css_class("popup-window");

        window.set_accessible_role(gtk4::AccessibleRole::Dialog);
        // AdwApplicationWindow's own minimum is 360×200; the popup's floor is 200 px (SCR-01).
        window.set_size_request(MIN_POPUP_WIDTH, 200);

        let list_clamp = adw::Clamp::builder()
            .maximum_size(UNCLAMPED)
            .tightening_threshold(UNCLAMPED)
            .build();
        let list_column_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(5)
            .css_classes(["popup-content"])
            .margin_top(5)
            .margin_bottom(5)
            .margin_start(5)
            .margin_end(5)
            .width_request(current_settings.window_size.0.max(MIN_POPUP_WIDTH))
            .build();

        // 1. Header row: Title (Coppy) -> Search field -> Preview toggle
        let header_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(5)
            .height_request(24)
            .css_classes(["header-row"])
            .margin_start(10)
            .margin_end(5)
            .build();

        let title_label = gtk4::Label::builder()
            .label("Coppy")
            .css_classes(["header-title", "popup-title", "on-surface-dim"])
            .xalign(0.0)
            .build();
        header_box.append(&title_label);

        let search_entry = gtk4::SearchEntry::builder()
            .hexpand(true)
            .placeholder_text(gettext("type to search…"))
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
        header_box.set_layout_manager(Some(header::HeaderLayout::default()));

        list_column_box.append(&header_box);

        // 2. Banner slot (SCR-01 reserved)
        let banner = adw::Banner::builder()
            .revealed(false)
            .css_classes(["banner-slot"])
            .build();
        list_column_box.append(&banner);

        // Callbacks placeholder cell
        let ctrl_cell: Rc<RefCell<Option<PopupController>>> = Rc::new(RefCell::new(None));

        let c_click = ctrl_cell.clone();
        let on_row_click = Rc::new(move |row: &RowObject, mods: Modifiers| {
            if let Some(ref c) = *c_click.borrow() {
                let row_id = row.id();
                let is_pin = row.is_pinned();
                {
                    let mut s = c.0.borrow_mut();
                    s.keyboard_navigating.set(false);
                    if is_pin {
                        for i in 0..s.pins_store.n_items() {
                            if let Some(r) = s.pins_store.item(i).and_downcast::<RowObject>() {
                                if r.id() == row_id {
                                    s.selected_target = SelectionTarget::Pin(i as usize);
                                    break;
                                }
                            }
                        }
                    } else {
                        for i in 0..s.history_store.n_items() {
                            if let Some(r) = s.history_store.item(i).and_downcast::<RowObject>() {
                                if r.id() == row_id {
                                    s.selected_target = SelectionTarget::History(i as usize);
                                    break;
                                }
                            }
                        }
                    }
                }
                let target = c.0.borrow().selected_target;
                c.apply_selection_target(target);
                let c_exec = c.clone();
                glib::MainContext::ref_thread_default().spawn_local(async move {
                    c_exec.execute_selection(mods).await;
                });
            }
        });

        let c_hover = ctrl_cell.clone();
        let on_row_hover = Rc::new(move |row: &RowObject| {
            if let Some(ref c) = *c_hover.borrow() {
                if c.0.borrow().keyboard_navigating.get() {
                    return;
                }
                let row_id = row.id();
                let is_pin = row.is_pinned();
                let mut target = SelectionTarget::None;
                {
                    let s = c.0.borrow();
                    if is_pin {
                        for i in 0..s.pins_store.n_items() {
                            if let Some(r) = s.pins_store.item(i).and_downcast::<RowObject>() {
                                if r.id() == row_id {
                                    target = SelectionTarget::Pin(i as usize);
                                    break;
                                }
                            }
                        }
                    } else {
                        for i in 0..s.history_store.n_items() {
                            if let Some(r) = s.history_store.item(i).and_downcast::<RowObject>() {
                                if r.id() == row_id {
                                    target = SelectionTarget::History(i as usize);
                                    break;
                                }
                            }
                        }
                    }
                }
                if target != SelectionTarget::None {
                    c.0.borrow_mut().selected_target = target;
                    c.apply_selection_target(target);
                }
            }
        });

        let c_drop = ctrl_cell.clone();
        let on_pin_drop = Rc::new(move |dragged: i64, target: i64, after: bool| {
            if let Some(ref c) = *c_drop.borrow() {
                c.drop_pin(dragged, target, after);
            }
        });

        let c_drag = ctrl_cell.clone();
        let on_pin_drag = Rc::new(move |dragging: bool| {
            if let Some(ref c) = *c_drag.borrow() {
                c.on_pin_drag(dragging);
            }
        });

        let row_callbacks = RowCallbacks {
            on_click: on_row_click,
            on_hover: on_row_hover,
            on_pin_drop,
            on_pin_drag,
        };

        // 3. Pins section
        let pins_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .css_classes(["pins-section"])
            .visible(false)
            .build();

        let pins_store = gio::ListStore::new::<RowObject>();
        let row_ctx = Rc::new(RowContext::default());
        let pins_factory = create_row_factory(row_ctx.clone(), Some(row_callbacks.clone()));
        let pins_list_view = gtk4::ListView::new(
            Some(gtk4::NoSelection::new(Some(pins_store.clone()))),
            Some(pins_factory),
        );
        pins_list_view.set_focusable(false);
        // Pins are whole at their natural height; only a screen too short for them scrolls them,
        // so the footer stays reachable (C-034, amending C-026).
        let pins_scrolled = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .propagate_natural_height(true)
            .child(&pins_list_view)
            .build();
        pins_box.append(&pins_scrolled);

        let pins_divider = gtk4::Separator::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .css_classes(["divider"])
            .margin_top(6)
            .margin_bottom(6)
            .margin_start(6)
            .margin_end(6)
            .visible(false)
            .build();

        list_column_box.append(&pins_box);
        list_column_box.append(&pins_divider);

        // 4. History list section (scrollable)
        let history_store = gio::ListStore::new::<RowObject>();
        let history_factory = create_row_factory(row_ctx.clone(), Some(row_callbacks));
        let history_list_view = gtk4::ListView::new(
            Some(gtk4::NoSelection::new(Some(history_store.clone()))),
            Some(history_factory),
        );
        history_list_view.set_focusable(false);

        let history_scrolled = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .propagate_natural_height(true)
            .vexpand(true)
            .child(&history_list_view)
            .build();
        list_column_box.append(&history_scrolled);

        // 5. Footer divider
        let footer_divider = gtk4::Separator::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .css_classes(["divider"])
            .margin_top(6)
            .margin_bottom(6)
            .margin_start(6)
            .margin_end(6)
            .build();
        list_column_box.append(&footer_divider);

        // 6. Footer
        let footer = FooterWidget::new();

        let c_fclick = ctrl_cell.clone();
        let on_footer_click = Rc::new(move |id: FooterItemId, mods: Modifiers| {
            if let Some(ref c) = *c_fclick.borrow() {
                let idx = match id {
                    FooterItemId::Clear => 0,
                    FooterItemId::Preferences => 1,
                    FooterItemId::About => 2,
                    FooterItemId::Quit => 3,
                };
                c.0.borrow_mut().selected_target = SelectionTarget::Footer(idx);
                c.apply_selection_target(SelectionTarget::Footer(idx));
                let c_exec = c.clone();
                glib::MainContext::ref_thread_default().spawn_local(async move {
                    c_exec.execute_selection(mods).await;
                });
            }
        });

        let c_fhover = ctrl_cell.clone();
        let on_footer_hover = Rc::new(move |idx: usize| {
            if let Some(ref c) = *c_fhover.borrow() {
                c.on_footer_hover(idx);
            }
        });
        footer.setup_events(on_footer_click, on_footer_hover);
        list_column_box.append(&footer.container);

        // 7. Preview pane and container assembly (SCR-02)
        let content_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(0)
            .build();

        let preview_divider = gtk4::Separator::builder()
            .orientation(gtk4::Orientation::Vertical)
            .css_classes(["divider"])
            .margin_start(5)
            .margin_end(5)
            .visible(false)
            .build();

        let c_pin_btn = ctrl_cell.clone();
        let on_pin_toggle = Rc::new(move |_id: i64, _is_pinned: bool| {
            if let Some(ref c) = *c_pin_btn.borrow() {
                c.toggle_pin_selected();
            }
        });

        let c_del_btn = ctrl_cell.clone();
        let on_delete = Rc::new(move |_id: i64| {
            if let Some(ref c) = *c_del_btn.borrow() {
                c.delete_selected();
            }
        });

        // SCR-02's *Copy text*: the recognised title as `text/plain` while the popup has focus,
        // through the same GDK clipboard the write-back uses; the popup stays open (TASK-3.1.4).
        let on_copy_text = Rc::new(move |title: String| copy_to_clipboard(&title));
        let c_copy_image = ctrl_cell.clone();
        let on_copy_image = Rc::new(move |id: i64| {
            if let Some(ref c) = *c_copy_image.borrow() {
                let c = c.clone();
                glib::MainContext::ref_thread_default().spawn_local(async move {
                    c.copy_item(id).await;
                });
            }
        });
        let preview = PreviewWidget::new(on_pin_toggle, on_delete, on_copy_text, on_copy_image);

        list_clamp.set_child(Some(&list_column_box));
        content_box.append(&list_clamp);
        content_box.append(&preview_divider);
        content_box.append(preview.revealer());

        // Maccy's panel moves by its background (maccy-parity → lastPosition); the margins and the
        // title are that background here, while the entry and rows keep their own clicks.
        move_by_background(&content_box, ctrl_cell.clone());
        window.set_content(Some(&content_box));

        let c_pt = ctrl_cell.clone();
        preview_toggle.connect_clicked(move |_| {
            if let Some(ref c) = *c_pt.borrow() {
                c.toggle_preview(true);
            }
        });

        let action_toggle_preview = gio::SimpleAction::new("toggle-preview", None);
        let c_atp = ctrl_cell.clone();
        action_toggle_preview.connect_activate(move |_, _| {
            if let Some(ref c) = *c_atp.borrow() {
                c.toggle_preview(true);
            }
        });
        window.add_action(&action_toggle_preview);

        let action_edit_item = gio::SimpleAction::new("edit-item", None);
        let c_aei = ctrl_cell.clone();
        action_edit_item.connect_activate(move |_, _| {
            if let Some(ref c) = *c_aei.borrow() {
                c.open_editor();
            }
        });
        window.add_action(&action_edit_item);

        let action_clear = gio::SimpleAction::new("clear", None);
        let c_ac = ctrl_cell.clone();
        action_clear.connect_activate(move |_, _| {
            if let Some(ref c) = *c_ac.borrow() {
                c.open_clear_dialog(false);
            }
        });
        app.add_action(&action_clear);
        window.add_action(&action_clear);

        let action_clear_all = gio::SimpleAction::new("clear-all", None);
        let c_aca = ctrl_cell.clone();
        action_clear_all.connect_activate(move |_, _| {
            if let Some(ref c) = *c_aca.borrow() {
                c.open_clear_dialog(true);
            }
        });
        app.add_action(&action_clear_all);
        window.add_action(&action_clear_all);

        let search_controller = SearchController::new();

        let is_composing = Rc::new(Cell::new(false));
        let keyboard_navigating = Rc::new(Cell::new(false));

        // Composing tracking on search entry delegate
        if let Some(delegate) = search_entry.delegate() {
            if let Ok(text) = delegate.downcast::<gtk4::Text>() {
                let is_comp = is_composing.clone();
                text.connect_closure(
                    "preedit-changed",
                    false,
                    glib::closure_local!(move |_text: gtk4::Text, preedit: &str| {
                        is_comp.set(!preedit.is_empty());
                    }),
                );
            }
        }

        let key_config = KeyConfig::new(
            &gsettings.string("pin-shortcut"),
            &gsettings.string("delete-shortcut"),
            &gsettings.string("toggle-preview-shortcut"),
            gsettings.boolean("paste-by-default"),
        );

        let default_target = Target {
            token: FocusToken(0),
            app_id: String::new(),
            wm_class: String::new(),
            is_terminal: false,
        };

        let state = Rc::new(RefCell::new(PopupState {
            window: window.clone(),
            search_entry: search_entry.clone(),
            banner,
            banner_view: None,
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
            preview_toggle: preview_toggle.clone(),
            content_box,
            list_column_box,
            list_clamp,
            preview_divider,
            preview,
            preview_side: Cell::new(PreviewSide::Right),
            preview_open: Cell::new(false),
            preview_extra: Cell::new(0),
            preview_client_resize: Cell::new(false),
            resize_start: Cell::new(0),
            resize_pending: DeltaAccumulator::default(),
            resize_tick_queued: Cell::new(false),
            resize_dirty: Cell::new(false),
            preview_toggle_key: self::preview::accel_label("<Control>space"),
            preview_closing: Cell::new(false),
            preview_wide: Cell::new(false),
            preview_settling: Cell::new(false),
            preview_reopen: Cell::new(false),
            pointer_hint: Cell::new(None),
            open_pointer: Cell::new(None),
            work_areas: Vec::new(),
            preview_early_side: Cell::new(None),
            preview_grow_tick: RefCell::new(None),
            preview_parked: Cell::new(false),
            pending_pin_select: Cell::new(None),
            rows_need_rebind: false,
            pin_dragging: Cell::new(false),
            window_moving: Cell::new(false),
            menu_returning: Cell::new(false),
            search_controller,
            current_snapshot: None,
            current_settings,
            selected_target: SelectionTarget::None,
            all_row_objects: Vec::new(),
            rebuilds: 0,
            dialog_open: false,
            was_active: false,
            pin_to: PinTo::Top,
            row_ctx,
            app: Some(app.clone()),
            backend: None,
            home_backend: None,
            own_frame: None,
            empty_clipboard: None,
            empty_viewport: Cell::new(0),
            target: default_target,
            worker: None,
            reader: None,
            key_config,
            cycle_machine: ShortcutCycleMachine::for_toggle_popup(),
            is_composing: is_composing.clone(),
            keyboard_navigating,
            notification_sink: None,
            gsettings: gsettings.clone(),
            placement_degraded: false,
        }));

        let controller = Self(state);
        *ctrl_cell.borrow_mut() = Some(controller.clone());

        // A ListView estimates its height until its rows are realized; the window asked for the
        // estimate when it opened and must ask again once the pins are measured (R8).
        let pins_scroller = controller
            .0
            .borrow()
            .pins_box
            .first_child()
            .and_downcast::<gtk4::ScrolledWindow>();
        if let Some(scroller) = pins_scroller {
            let c_pins = controller.clone();
            scroller.vadjustment().connect_upper_notify(move |_| {
                let c_pins = c_pins.clone();
                glib::idle_add_local_once(move || c_pins.update_window_height());
            });
        }

        // Connect focus-loss hide
        let c_active = controller.clone();
        window.connect_is_active_notify(move |win| {
            let active = win.is_active();
            if active {
                let c_settle = c_active.clone();
                let win_settle = win.clone();
                // The seat's modifier state arrives with the keyboard's enter, after activation.
                glib::idle_add_local_once(move || {
                    let alt_down = gtk4::prelude::WidgetExt::display(&win_settle)
                        .default_seat()
                        .and_then(|seat| seat.keyboard())
                        .is_some_and(|kb| {
                            kb.modifier_state().contains(gdk::ModifierType::ALT_MASK)
                        });
                    c_settle
                        .0
                        .borrow_mut()
                        .cycle_machine
                        .settle_opening(alt_down);
                });
            }
            c_active.on_active_changed(active);
        });

        // Key controller in Capture phase (§5.10)
        let key_controller = gtk4::EventControllerKey::new();
        key_controller.set_propagation_phase(gtk4::PropagationPhase::Capture);

        let c_key = controller.clone();
        // The `modifiers` signal carries the state before the key on Wayland, so Shift is followed
        // through its own key events (MC-20, 2026-10-20).
        key_controller.connect_key_pressed(move |controller, keyval, _keycode, state| {
            if matches!(keyval, gdk::Key::Shift_L | gdk::Key::Shift_R) {
                c_key.0.borrow_mut().footer.update_shift_state(true);
            }
            c_key.handle_key_pressed(keyval, chord_modifiers(controller, keyval, state))
        });

        let c_rel = controller.clone();
        key_controller.connect_key_released(move |_, keyval, _keycode, _state| {
            if matches!(keyval, gdk::Key::Shift_L | gdk::Key::Shift_R) {
                c_rel.0.borrow_mut().footer.update_shift_state(false);
            }
            c_rel.handle_key_released(keyval);
        });

        let c_mod = controller.clone();
        key_controller.connect_modifiers(move |_, state| {
            let mut s = c_mod.0.borrow_mut();
            s.cycle_machine
                .settle_opening(state.contains(gdk::ModifierType::ALT_MASK));
            glib::Propagation::Proceed
        });

        window.add_controller(key_controller);

        // Keyboard navigation mutes hover so a row scrolled under a still pointer cannot take the
        // selection; a real pointer move in window coordinates lifts it (SCR-01 → Keyboard).
        let pointer_motion = gtk4::EventControllerMotion::new();
        pointer_motion.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let last_pointer = Rc::new(Cell::new((f64::NAN, f64::NAN)));
        let c_motion = controller.clone();
        pointer_motion.connect_motion(move |_, x, y| {
            let (lx, ly) = last_pointer.replace((x, y));
            if (x - lx).abs() > 1.0 || (y - ly).abs() > 1.0 {
                c_motion.0.borrow().keyboard_navigating.set(false);
            }
        });
        window.add_controller(pointer_motion);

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

        // Apply initial settings and listen for gsettings changes
        controller.apply_settings(gsettings);
        let c_set = controller.clone();
        gsettings.connect_changed(None, move |gset, _| {
            c_set.apply_settings(gset);
        });

        controller.setup_preview_resize();
        controller
    }

    pub fn apply_settings(&self, gsettings: &gio::Settings) {
        let settings = PopupSettings::from_settings(gsettings);
        let mut s = self.0.borrow_mut();
        s.current_settings = settings.clone();
        s.preview.set_shortcuts(
            &gsettings.string("pin-shortcut"),
            &gsettings.string("delete-shortcut"),
        );
        s.preview.set_show_swatch(settings.show_hex_color_swatch);
        s.preview_toggle_key =
            self::preview::accel_label(&gsettings.string("toggle-preview-shortcut"));
        update_toggle_tooltip(&s);
        // TASK-3.2.1: the shortcut keys and paste-by-default apply without reopening the popup.
        s.key_config = KeyConfig::new(
            &gsettings.string("pin-shortcut"),
            &gsettings.string("delete-shortcut"),
            &gsettings.string("toggle-preview-shortcut"),
            gsettings.boolean("paste-by-default"),
        );

        s.title_label.set_visible(settings.show_title);
        s.footer.container.set_visible(settings.show_footer);
        s.footer_divider.set_visible(settings.show_footer);

        match settings.search_visibility {
            settings::SearchVisibility::Always => {
                s.header_box.set_visible(settings.show_search);
            }
            settings::SearchVisibility::DuringSearch => {
                s.header_box
                    .set_visible(settings.show_search && !s.search_entry.text().is_empty());
            }
        }
        s.window
            .set_default_size(rest_width(settings.window_size.0), settings.window_size.1);
        s.list_column_box
            .set_width_request(settings.window_size.0.max(MIN_POPUP_WIDTH));

        s.row_ctx.highlight_match.set(settings.highlight_match);
        s.row_ctx
            .show_app_icons
            .set(settings.show_application_icons);
        if s.row_ctx.set_image_max_height(settings.image_max_height) {
            s.rows_need_rebind = true;
        }
        s.row_ctx
            .match_colors
            .set(stylesheet_match_colors(&s.window));

        // SCR-01 "Pins at bottom": the pins section and its divider move below the list.
        s.pin_to = PinTo::from_setting(&gsettings.string("pin-to")).unwrap_or(PinTo::Top);
        match s.pin_to {
            PinTo::Top => {
                s.list_column_box
                    .reorder_child_after(&s.pins_box, Some(&s.banner));
                s.list_column_box
                    .reorder_child_after(&s.pins_divider, Some(&s.pins_box));
            }
            PinTo::Bottom => {
                s.list_column_box
                    .reorder_child_after(&s.pins_divider, Some(&s.history_scrolled));
                s.list_column_box
                    .reorder_child_after(&s.pins_box, Some(&s.pins_divider));
            }
        }
    }

    pub fn window(&self) -> adw::ApplicationWindow {
        self.0.borrow().window.clone()
    }

    pub fn set_worker(&self, worker: StoreWorkerHandle) {
        self.0.borrow_mut().worker = Some(worker);
    }

    pub fn set_reader(&self, reader: StoreReaderHandle) {
        let mut s = self.0.borrow_mut();
        *s.row_ctx.reader.borrow_mut() = Some(reader.clone());
        s.reader = Some(reader);
    }

    #[allow(dead_code)]
    pub fn selected_target(&self) -> SelectionTarget {
        self.0.borrow().selected_target
    }

    /// The selected row's item id (TASK-3.1.2: `App1.Get(selected)`); `None` when the selection
    /// is not a row (`Footer`, `None`) or the row left the stores meanwhile.
    pub fn selected_item_id(&self) -> Option<i64> {
        let state = self.0.borrow();
        let (store, index) = match state.selected_target {
            SelectionTarget::Pin(index) => (&state.pins_store, index),
            SelectionTarget::History(index) => (&state.history_store, index),
            SelectionTarget::Footer(_) | SelectionTarget::None => return None,
        };
        store
            .item(u32::try_from(index).ok()?)
            .and_then(|row| row.downcast_ref::<RowObject>().map(|row| row.id()))
    }

    #[allow(dead_code)]
    pub fn pins_count(&self) -> u32 {
        self.0.borrow().pins_store.n_items()
    }

    #[allow(dead_code)]
    pub fn history_count(&self) -> u32 {
        self.0.borrow().history_store.n_items()
    }

    #[allow(dead_code)]
    pub fn pins_store(&self) -> gio::ListStore {
        self.0.borrow().pins_store.clone()
    }

    #[allow(dead_code)]
    pub fn history_store(&self) -> gio::ListStore {
        self.0.borrow().history_store.clone()
    }

    #[allow(dead_code)]
    pub fn banner(&self) -> adw::Banner {
        self.0.borrow().banner.clone()
    }

    pub fn apply_banner(&self, next: Option<crate::banner::Banner>, actions: BannerActions) {
        let mut s = self.0.borrow_mut();
        let widget = s.banner.clone();
        let view = s
            .banner_view
            .get_or_insert_with(|| BannerView::new(widget, actions));
        view.set(next);
    }

    #[allow(dead_code)]
    pub fn search_entry(&self) -> gtk4::SearchEntry {
        self.0.borrow().search_entry.clone()
    }

    #[allow(dead_code)]
    pub fn header_box(&self) -> gtk4::Box {
        self.0.borrow().header_box.clone()
    }

    #[allow(dead_code)]
    pub fn pins_box(&self) -> gtk4::Box {
        self.0.borrow().pins_box.clone()
    }

    #[allow(dead_code)]
    pub fn footer_box(&self) -> gtk4::Box {
        self.0.borrow().footer.container.clone()
    }

    #[allow(dead_code)]
    pub fn set_notification_sink(&self, sink: Option<NotificationSink>) {
        self.0.borrow_mut().notification_sink = sink;
    }

    #[allow(dead_code)]
    pub fn set_composing(&self, composing: bool) {
        self.0.borrow().is_composing.set(composing);
    }

    #[allow(dead_code)]
    pub fn is_composing(&self) -> bool {
        self.0.borrow().is_composing.get()
    }

    #[allow(dead_code)]
    pub fn set_dialog_open(&self, open: bool) {
        self.0.borrow_mut().dialog_open = open;
    }

    #[allow(dead_code)]
    pub fn set_key_config(&self, config: KeyConfig) {
        self.0.borrow_mut().key_config = config;
    }

    #[allow(dead_code)]
    pub fn set_backend_and_target(&self, backend: Option<BackendInvoker>, target: Target) {
        let mut s = self.0.borrow_mut();
        s.backend = backend;
        s.target = target;
    }

    pub fn set_snapshot(&self, snapshot: Arc<Snapshot>) {
        let mut s = self.0.borrow_mut();
        // Rebuilding 10k row objects costs time on the popup-open path; an unchanged
        // generation has nothing new (TASK-2.3.2-R2).
        if s.current_snapshot
            .as_ref()
            .map(|current| current.generation)
            == Some(snapshot.generation)
            && !s.all_row_objects.is_empty()
        {
            return;
        }
        s.rebuilds += 1;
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

            // Apply visibility for during-search; a hidden field stays hidden (TASK-2.3.2-R11).
            if s.current_settings.search_visibility == settings::SearchVisibility::DuringSearch {
                s.header_box
                    .set_visible(s.current_settings.show_search && !query.is_empty());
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
        // Separate pinned and unpinned matches in results.hits order (§5.6)
        let (pin_rows, history_rows) = list::order_search_rows(&s.all_row_objects, &results.hits);
        list::assign_key_hints(&history_rows);

        // A splice keeps the same row objects bound, sized at the old height: empty first.
        if std::mem::take(&mut s.rows_need_rebind) {
            s.pins_store.remove_all();
            s.history_store.remove_all();
        }
        // Splice into ListStores
        s.pins_store.splice(0, s.pins_store.n_items(), &pin_rows);
        s.history_store
            .splice(0, s.history_store.n_items(), &history_rows);

        // Visibility of pins and divider
        let has_pins = !pin_rows.is_empty();
        s.pins_box.set_visible(has_pins);
        s.pins_divider.set_visible(has_pins);

        let hit_count = pin_rows.len() + history_rows.len();

        // Initial selection according to C-021
        let moved_pin = s
            .pending_pin_select
            .take()
            .and_then(|id| pin_rows.iter().position(|row| row.id() == id));
        let initial_sel = match moved_pin {
            Some(index) => SelectionTarget::Pin(index),
            None => decide_initial_selection(
                is_empty_query,
                pin_rows.len(),
                history_rows.len(),
                s.pin_to,
            ),
        };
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

        // Clear every selected row, not the stored index: after a splice the index names a
        // different (reused) row object and the old one would stay selected (TASK-2.3.2-R2).
        for row in s.all_row_objects.iter().filter(|row| row.is_selected()) {
            row.set_selected(false);
        }

        // Update selected state on target row
        match target {
            SelectionTarget::Pin(idx) => {
                if let Some(row) = s.pins_store.item(idx as u32).and_downcast::<RowObject>() {
                    row.set_selected(true);
                }
            }
            SelectionTarget::History(idx) => {
                if let Some(row) = s.history_store.item(idx as u32).and_downcast::<RowObject>() {
                    row.set_selected(true);
                    s.history_list_view
                        .scroll_to(idx as u32, gtk4::ListScrollFlags::FOCUS, None);
                }
            }
            _ => {}
        }

        // Footer selection
        match target {
            SelectionTarget::Footer(idx) => s.footer.set_selected_index(Some(idx)),
            _ => s.footer.set_selected_index(None),
        }

        // Preview update & Auto-open trigger (SCR-02, PROJECT-PLAN §5.9)
        let selected_id = match target {
            SelectionTarget::Pin(idx) => s
                .pins_store
                .item(idx as u32)
                .and_downcast::<RowObject>()
                .map(|r| r.id()),
            SelectionTarget::History(idx) => s
                .history_store
                .item(idx as u32)
                .and_downcast::<RowObject>()
                .map(|r| r.id()),
            _ => None,
        };

        if let Some(id) = selected_id {
            let summary = s
                .current_snapshot
                .as_ref()
                .and_then(|snap| snap.rows.iter().find(|r| r.id == id).cloned());
            if s.preview_parked.replace(false) && !s.preview_open.get() {
                let c = self.clone();
                glib::idle_add_local_once(move || c.open_preview());
            } else if s.preview_open.get() {
                s.preview
                    .update_content(summary.as_ref(), s.reader.as_ref());
            } else if s.current_settings.open_preview_automatically {
                let should_schedule = s
                    .preview
                    .auto_open
                    .borrow_mut()
                    .on_selection_changed(Some(id), false);
                if should_schedule {
                    let delay = s.current_settings.preview_delay;
                    let c = self.clone();
                    s.preview.schedule_auto_open(
                        delay,
                        Rc::new(move || {
                            c.open_preview();
                        }),
                    );
                } else {
                    s.preview.cancel_auto_open();
                }
            }
        } else {
            s.preview.cancel_auto_open();
            s.preview
                .auto_open
                .borrow_mut()
                .on_selection_changed(None, s.preview_open.get());
            // The pane would keep the last item beside an empty list (SCR-01 "No results").
            if s.preview_open.get() && !matches!(target, SelectionTarget::Footer(_)) {
                s.preview_parked.set(true);
                let c = self.clone();
                glib::idle_add_local_once(move || c.close_preview(false));
            }
        }
    }

    pub fn update_window_height(&self) {
        let s = self.0.borrow();
        // The window asks for its natural height: the fixed parts with every pin, plus a history
        // viewport that follows its rows between the three-row floor and `window-size.1` (§5.9,
        // C-026). Its minimum keeps only the floor, so a short screen shrinks pins first (C-034).
        s.history_scrolled.set_min_content_height(0);
        s.history_scrolled.set_max_content_height(0);
        let (_, fixed, ..) = s.list_column_box.measure(gtk4::Orientation::Vertical, -1);
        s.empty_viewport.set(
            s.history_scrolled
                .measure(gtk4::Orientation::Vertical, -1)
                .1,
        );
        let (_, rows_natural, ..) = s.history_list_view.measure(gtk4::Orientation::Vertical, -1);
        let rows = s.history_store.n_items() as i32;
        let row_height = if rows > 0 && rows_natural > 0 {
            (rows_natural / rows).max(ROW_MIN_HEIGHT)
        } else {
            ROW_MIN_HEIGHT
        };
        let floor = 3 * row_height;
        let room = (s.current_settings.window_size.1 - fixed).max(floor);
        let viewport = rows_natural.clamp(floor, room);
        s.history_scrolled.set_max_content_height(viewport);
        s.history_scrolled.set_min_content_height(floor);

        let width = if s.preview_wide.get() {
            rest_width(s.current_settings.window_size.0) + s.preview_extra.get()
        } else {
            rest_width(s.current_settings.window_size.0)
        };
        let width = if s.dialog_open {
            width.max(DIALOG_MIN_WIDTH)
        } else {
            width
        };
        // An editor dialog needs room of its own (TASK-2.3.5).
        let height = if s.dialog_open {
            420
        } else {
            s.window
                .child()
                .map_or(1, |child| child.measure(gtk4::Orientation::Vertical, -1).1)
        };
        // Mutter keeps a window inside the work area; a layer surface gets what it asks for.
        let max = s.own_frame.as_ref().and_then(|frame| frame.max_size());
        let (width, height) =
            max.map_or((width, height), |max| (width.min(max.0), height.min(max.1)));
        s.window.set_default_size(width, height);
    }

    /// Pointer motion over footer row `idx`; a disabled row takes no selection (TASK-2.3.3-R4).
    pub fn on_footer_hover(&self, idx: usize) {
        {
            let s = self.0.borrow();
            tracing::debug!(
                idx,
                selectable = s.footer.is_selectable(idx),
                preview_open = s.preview_open.get(),
                width = s.window.width(),
                focus = ?gtk4::prelude::RootExt::focus(&s.window).map(|w| w.type_().name()),
                "footer hover"
            );
            if s.keyboard_navigating.get() || !s.footer.is_selectable(idx) {
                return;
            }
        }
        // Each footer motion lands here; a second close would slide the frame back again.
        if self.0.borrow().preview_open.get() {
            self.close_preview(false);
        }
        self.0.borrow_mut().selected_target = SelectionTarget::Footer(idx);
        self.apply_selection_target(SelectionTarget::Footer(idx));
    }

    pub fn focus_search_entry(&self) {
        self.0.borrow().search_entry.grab_focus();
    }

    pub fn open_editor(&self) {
        let (summary, worker, reader, snapshot, alphabet, special_symbols, img_label) = {
            let s = self.0.borrow();
            let current_id = match s.selected_target {
                SelectionTarget::Pin(idx) => s
                    .pins_store
                    .item(idx as u32)
                    .and_downcast::<RowObject>()
                    .map(|r| r.id()),
                SelectionTarget::History(idx) => s
                    .history_store
                    .item(idx as u32)
                    .and_downcast::<RowObject>()
                    .map(|r| r.id()),
                _ => None,
            };
            let Some(id) = current_id else {
                return;
            };
            let summary = s
                .current_snapshot
                .as_ref()
                .and_then(|snap| snap.rows.iter().find(|r| r.id == id).cloned());
            let Some(sum) = summary else {
                return;
            };

            let worker = s.worker.clone();
            let reader = s.reader.clone();
            let snapshot = s.current_snapshot.clone();
            let alphabet = s.current_settings.pin_alphabet.clone();
            let special_symbols = s.current_settings.show_special_symbols;
            let img_label = s.current_settings.image_label.clone();
            (
                sum,
                worker,
                reader,
                snapshot,
                alphabet,
                special_symbols,
                img_label,
            )
        };

        editor::open_item_editor(
            self.clone(),
            summary.id,
            summary,
            worker,
            reader,
            snapshot,
            alphabet,
            special_symbols,
            img_label,
        );
    }

    async fn run_clear_sequence(
        window: &adw::ApplicationWindow,
        worker: Option<&coppy_desktop::store_worker::StoreWorkerHandle>,
        clear_system_clipboard: bool,
        clear_kind: clear::ClearKind,
        controller: &PopupController,
    ) {
        let mut actions = Vec::new();
        clear::execute_clear_sequence(&mut actions, clear_system_clipboard, clear_kind);
        for action in actions {
            match action {
                clear::ClearSequenceAction::EmptyClipboard => {
                    let emptier = controller.0.borrow().empty_clipboard.clone();
                    match emptier {
                        Some(empty) => {
                            if !empty().await {
                                tracing::warn!("clear: emptying the system clipboard was refused");
                                clear::clear_system_clipboard_if_needed(true, window);
                            }
                        }
                        None => clear::clear_system_clipboard_if_needed(true, window),
                    }
                }
                clear::ClearSequenceAction::SendCommand(kind) => {
                    if let Some(worker) = worker {
                        let res = match kind {
                            clear::ClearKind::Clear => worker.clear().await,
                            clear::ClearKind::ClearAll => worker.clear_all().await,
                        };
                        if let Err(err) = res {
                            tracing::error!(kind = err.kind(), "clear error");
                        }
                    }
                }
                clear::ClearSequenceAction::HideWindow => {
                    controller.hide();
                }
            }
        }
    }

    pub fn open_clear_dialog(&self, clear_all: bool) {
        let (suppress_clear_alert, clear_system_clipboard, worker, window) = {
            let s = self.0.borrow();
            (
                s.current_settings.suppress_clear_alert,
                s.current_settings.clear_system_clipboard,
                s.worker.clone(),
                s.window.clone(),
            )
        };

        let clear_kind = clear::determine_clear_kind(clear_all);

        if clear::should_suppress_alert(suppress_clear_alert) {
            let this = self.clone();
            glib::MainContext::ref_thread_default().spawn_local(async move {
                Self::run_clear_sequence(
                    &window,
                    worker.as_ref(),
                    clear_system_clipboard,
                    clear_kind,
                    &this,
                )
                .await;
            });
            return;
        }

        self.0.borrow_mut().dialog_open = true;
        window.set_default_size(
            window.default_width().max(DIALOG_MIN_WIDTH),
            window.default_height(),
        );

        let (alert, check) = clear::build_clear_alert();
        let this = self.clone();
        let gsettings = self.0.borrow().gsettings.clone();
        let win = window.clone();

        alert.choose(Some(&window), gio::Cancellable::NONE, move |response| {
            this.0.borrow_mut().dialog_open = false;
            this.update_window_height();
            let decision = clear::handle_dialog_response(response.as_str(), check.is_active());
            match decision {
                clear::ClearOutcomeDecision::Execute {
                    write_suppress_setting,
                } => {
                    if write_suppress_setting {
                        let _ = gsettings.set_boolean("suppress-clear-alert", true);
                        this.0.borrow_mut().current_settings.suppress_clear_alert = true;
                    }
                    let worker = worker.clone();
                    let this_close = this.clone();
                    glib::MainContext::ref_thread_default().spawn_local(async move {
                        Self::run_clear_sequence(
                            &win,
                            worker.as_ref(),
                            clear_system_clipboard,
                            clear_kind,
                            &this_close,
                        )
                        .await;
                    });
                }
                clear::ClearOutcomeDecision::Dismiss => {
                    this.focus_search_entry();
                }
            }
        });
    }

    pub fn toggle_preview(&self, by_hand: bool) {
        {
            let s = self.0.borrow();
            if s.preview_settling.get() {
                s.preview_reopen.set(!s.preview_reopen.get());
                return;
            }
        }
        let is_open = self.0.borrow().preview_open.get();
        if is_open {
            self.close_preview(by_hand);
        } else {
            self.open_preview();
        }
    }

    pub fn open_preview(&self) {
        let (backend, current_width, extra) = {
            let s = self.0.borrow();
            // An auto-open timer can fire while a hand-opened pane is still sliding in: a second
            // slide would widen the window again (TASK-2.3.4-R3).
            s.preview.cancel_auto_open();
            if s.preview_settling.get() {
                s.preview_reopen.set(true);
                return;
            }
            if s.preview_open.replace(true) {
                return;
            }
            // Reopened while it slides out: the window is still wide, so it must not grow again.
            if s.preview_closing.replace(false) {
                s.preview_divider.set_visible(true);
                s.preview_toggle.add_css_class("active");
                update_toggle_tooltip(&s);
                show_selected_in_preview(&s);
                return;
            }
            // The list keeps its width while the window grows around it (TASK-2.3.4-R6).
            let list_width = s.list_column_box.width().max(1);
            s.list_clamp.set_maximum_size(list_width);
            s.list_clamp.set_tightening_threshold(list_width);
            s.list_clamp.set_hexpand(false);
            s.preview.set_width(s.current_settings.preview_width);
            // Visible only to be measured: it joins the layout once the side is known.
            s.preview_divider.set_visible(true);
            let divider = s
                .preview_divider
                .measure(gtk4::Orientation::Horizontal, -1)
                .1;
            s.preview_divider.set_visible(false);
            let extra = s.current_settings.preview_width + divider;
            s.preview_extra.set(extra);
            tracing::debug!(width = s.window.width(), extra, "preview opening");
            (
                s.backend.clone(),
                rest_width(s.current_settings.window_size.0),
                extra,
            )
        };

        // An own frame is widened in the frame the pane is laid out in: nothing to lay out ahead.
        if backend.is_some() && self.own_frame().is_none() {
            self.arm_early_layout(extra);
        }
        let this = self.clone();
        glib::MainContext::ref_thread_default().spawn_local(async move {
            let slide_outcome = if let Some(ref b) = backend {
                Some((b.slide)(extra).await)
            } else {
                None
            };

            let (side, need_client_resize) = decide_side(slide_outcome);
            {
                let s = this.0.borrow();
                if let Some(tick) = s.preview_grow_tick.take() {
                    tick.remove();
                }
                let early = s.preview_early_side.take();
                s.preview_wide.set(true);
                // Closed while the shell widened the window: the close path narrows it again.
                if !s.preview_open.get() {
                    return;
                }
                s.preview_client_resize.set(need_client_resize);
                s.preview_toggle.add_css_class("active");
                update_toggle_tooltip(&s);
                if early != Some(side) || need_client_resize {
                    lay_out_preview(&s, side);
                }
                if need_client_resize {
                    s.window
                        .set_default_size(current_width + extra, s.window.default_height());
                }
            }
            this.update_window_height();
        });
    }

    /// The bridge answers after the frame it widened was drawn, so the pane laid out on its answer
    /// left that first wide frame blank (C-078). When the side is known beforehand — the panel
    /// button's — the pane is laid out in the frame the window grows in.
    fn arm_early_layout(&self, extra: i32) {
        let s = self.0.borrow();
        let Some(side) = predicted_preview_side(
            &s.current_settings.present_request,
            s.open_pointer.get(),
            s.window.width(),
            extra,
            &monitor_rects(&s.window),
            &s.work_areas,
        ) else {
            return;
        };
        let Some(start) = s.window.surface().map(|surface| surface.width()) else {
            return;
        };
        let this = self.clone();
        let tick = s.window.add_tick_callback(move |window, _| {
            let grown = window
                .surface()
                .is_some_and(|surface| surface.width() > start);
            if !grown {
                return glib::ControlFlow::Continue;
            }
            let s = this.0.borrow();
            s.preview_grow_tick.take();
            if s.preview_open.get() {
                lay_out_preview(&s, side);
                s.preview_early_side.set(Some(side));
            }
            glib::ControlFlow::Break
        });
        if let Some(old) = s.preview_grow_tick.replace(Some(tick)) {
            old.remove();
        }
    }

    pub fn close_preview(&self, by_hand: bool) {
        self.end_preview_resize();
        let (backend, current_width, extra) = {
            let s = self.0.borrow();
            if !s.preview_open.replace(false) {
                return;
            }
            s.preview_closing.set(true);
            // Gone a layout before the frame narrows: a window still wider than the narrowed frame
            // keeps its width, and a left-side frame then never gets its x back (TASK-2.3.4-R6).
            s.preview_divider.set_visible(false);
            s.preview.reveal(false);
            s.preview_toggle.remove_css_class("active");
            update_toggle_tooltip(&s);
            if by_hand {
                s.preview.auto_open.borrow_mut().on_hand_close();
            } else {
                s.preview.auto_open.borrow_mut().on_footer_hover_close();
            }
            (
                s.backend.clone(),
                rest_width(s.current_settings.window_size.0),
                s.preview_extra.get(),
            )
        };

        let this = self.clone();
        glib::MainContext::ref_thread_default().spawn_local(async move {
            // GTK cannot shrink the window below the pane while it still slides out, and keeps the
            // wider size afterwards (TASK-2.3.4-R3).
            // The slide runs on the frame clock, so its duration is a floor, not a promise: wait
            // until the pane is really gone, then one more frame for the smaller size (R6).
            let revealer = this.0.borrow().preview.revealer().clone();
            let slide_ms = u64::from(revealer.transition_duration());
            glib::timeout_future(Duration::from_millis(slide_ms)).await;
            let mut waited = slide_ms;
            while revealer.is_child_revealed() && waited < 4 * slide_ms + 1_000 {
                glib::timeout_future(Duration::from_millis(16)).await;
                waited += 16;
            }
            glib::timeout_future(Duration::from_millis(50)).await;
            {
                let s = this.0.borrow();
                // From here an opening waits for the narrowing to settle (`preview_settling`).
                if !s.preview_closing.replace(false) {
                    tracing::debug!("preview reopened before its close finished");
                    return;
                }
                s.preview_settling.set(true);
            }
            if let Some(ref b) = backend {
                let outcome = (b.slide)(-extra).await;
                tracing::debug!(
                    ?outcome,
                    width = this.0.borrow().window.width(),
                    "preview closed"
                );
            }
            {
                let s = this.0.borrow();
                s.preview_wide.set(false);
                s.window
                    .set_default_size(current_width, s.window.default_height());
            }
            // The list follows the window again only once the window is narrow: released earlier
            // it would fill the wide frame for a few frames, then shrink back (TASK-2.3.4-R9).
            let mut waited = 0;
            while waited < 300 && this.window_is_wider_than_closed(current_width) {
                glib::timeout_future(Duration::from_millis(16)).await;
                waited += 16;
            }
            release_list_width(&this.0.borrow());
            this.update_window_height();
            // A narrowing that lands while GTK still lays out the old width leaves the frame a few
            // pixels wide, and GTK keeps it: trim the rest from the right edge (TASK-2.3.4-R6).
            glib::timeout_future(Duration::from_millis(100)).await;
            let excess = {
                let s = this.0.borrow();
                let content = s.window.child().map_or(0, |child| {
                    child.measure(gtk4::Orientation::Horizontal, -1).0
                });
                s.window.width() - content.max(current_width)
            };
            if excess > 0 {
                if let Some(ref b) = backend {
                    let target = this.0.borrow().window.width() - excess;
                    let outcome = (b.slide)(-excess).await;
                    tracing::debug!(excess, ?outcome, "preview close trimmed the frame");
                    let mut waited = 0;
                    while this.0.borrow().window.width() > target && waited < 300 {
                        glib::timeout_future(Duration::from_millis(16)).await;
                        waited += 16;
                    }
                }
            }
            let reopen = {
                let s = this.0.borrow();
                s.preview_settling.set(false);
                s.preview_reopen.replace(false)
            };
            if reopen {
                this.open_preview();
            }
        });
    }

    /// More than the few pixels a narrowing may leave (the trim below removes those).
    fn window_is_wider_than_closed(&self, closed_width: i32) -> bool {
        let s = self.0.borrow();
        let content = s.window.child().map_or(0, |child| {
            child.measure(gtk4::Orientation::Horizontal, -1).0
        });
        s.window.width() > content.max(closed_width) + 24
    }

    /// The divider takes a drag, and Left/Right while focused (§13 item 1); the width is written
    /// once, when either ends (TASK-2.3.4-R4, C-042).
    fn setup_preview_resize(&self) {
        let (content_box, divider) = {
            let s = self.0.borrow();
            (s.content_box.clone(), s.preview_divider.clone())
        };
        divider.set_focusable(true);

        // The divider is a hairline: its margins are the grab zone.
        let in_zone = {
            let (content_box, divider) = (content_box.clone(), divider.clone());
            Rc::new(move |x: f64| {
                divider.is_visible()
                    && divider.compute_bounds(&content_box).is_some_and(|b| {
                        x >= f64::from(b.x()) - 6.0 && x <= f64::from(b.x() + b.width()) + 6.0
                    })
            })
        };
        // The divider does not move on screen while the window grows around the list, so the
        // pointer is followed in its coordinates, not the window's (the frame can move).
        let divider_x = {
            let (content_box, divider) = (content_box.clone(), divider.clone());
            Rc::new(move |x: f64, y: f64| {
                content_box
                    .compute_point(&divider, &gtk4::graphene::Point::new(x as f32, y as f32))
                    .map(|p| f64::from(p.x()))
            })
        };

        let drag = gtk4::GestureDrag::new();
        drag.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let begin_x = Rc::new(Cell::new(0.0_f64));
        let steady: Rc<RefCell<Option<SteadyDrag>>> = Rc::default();
        {
            let (c, in_zone, divider_x, begin_x, steady) = (
                self.clone(),
                in_zone.clone(),
                divider_x.clone(),
                begin_x.clone(),
                steady.clone(),
            );
            drag.connect_drag_begin(move |gesture, x, y| match divider_x(x, y) {
                Some(local) if in_zone(x) && c.begin_preview_resize() => {
                    begin_x.set(local);
                    steady.replace(c.follow_left_divider((x, y)));
                    gesture.set_state(gtk4::EventSequenceState::Claimed);
                }
                _ => {
                    gesture.set_state(gtk4::EventSequenceState::Denied);
                }
            });
        }
        {
            let (c, divider_x, begin_x, steady) = (
                self.clone(),
                divider_x.clone(),
                begin_x.clone(),
                steady.clone(),
            );
            drag.connect_drag_update(move |gesture, _, _| {
                let sequence = gesture.current_sequence();
                let Some((x, y)) = gesture.point(sequence.as_ref()) else {
                    return;
                };
                if let Some(steady) = &*steady.borrow() {
                    if let Some(at) = c.in_window(x, y) {
                        steady.moved(at, gesture.current_event_time());
                    }
                    return;
                }
                if let Some(local) = divider_x(x, y) {
                    c.drag_preview_by((local - begin_x.get()).round() as i32);
                }
            });
        }
        {
            let c = self.clone();
            drag.connect_drag_end(move |_, _, _| match steady.take() {
                Some(steady) => steady.end(),
                None => c.end_preview_resize(),
            });
        }
        content_box.add_controller(drag);

        let motion = gtk4::EventControllerMotion::new();
        {
            let (content_box, in_zone) = (content_box.clone(), in_zone.clone());
            motion.connect_motion(move |_, x, _| {
                let cursor = in_zone(x).then_some("col-resize");
                content_box.set_cursor_from_name(cursor);
            });
        }
        {
            let content_box = content_box.clone();
            motion.connect_leave(move |_| content_box.set_cursor_from_name(None));
        }
        content_box.add_controller(motion);

        let keys = gtk4::EventControllerKey::new();
        {
            let c = self.clone();
            keys.connect_key_pressed(move |_, key, _, state| {
                let step = if state.contains(gdk::ModifierType::SHIFT_MASK) {
                    50
                } else {
                    10
                };
                match key {
                    gdk::Key::Left => c.nudge_preview(-step),
                    gdk::Key::Right => c.nudge_preview(step),
                    _ => return glib::Propagation::Proceed,
                }
                glib::Propagation::Stop
            });
        }
        divider.add_controller(keys);
        let focus = gtk4::EventControllerFocus::new();
        {
            let c = self.clone();
            focus.connect_leave(move |_| c.end_preview_resize());
        }
        divider.add_controller(focus);
    }

    /// A point of the content box, in the window's coordinates.
    fn in_window(&self, x: f64, y: f64) -> Option<(f64, f64)> {
        let s = self.0.borrow();
        let at = gtk4::graphene::Point::new(x as f32, y as f32);
        let at = s.content_box.compute_point(&s.window, &at)?;
        Some((f64::from(at.x()), f64::from(at.y())))
    }

    /// A pane on the left of a popup that places itself: the window's left edge moves with the drag, so
    /// the pointer is followed from the list's edge, which does not.
    fn follow_left_divider(&self, (x, y): (f64, f64)) -> Option<SteadyDrag> {
        let window = {
            let s = self.0.borrow();
            if s.own_frame.is_none() || s.preview_side.get() != PreviewSide::Left {
                return None;
            }
            s.window.clone()
        };
        let from = self.in_window(x, y)?.0 - f64::from(window.width());
        let (c, done) = (self.clone(), self.clone());
        Some(SteadyDrag::follow(
            &window,
            (true, false),
            move |(x, _)| {
                let to = x - f64::from(c.window().width());
                c.drag_preview_by((to - from).round() as i32);
            },
            move || done.end_preview_resize(),
        ))
    }

    /// Starts a drag from the pane's current width; false when no pane is settled open.
    pub fn begin_preview_resize(&self) -> bool {
        let s = self.0.borrow();
        if !s.preview_open.get() || !s.preview_wide.get() || s.preview_closing.get() {
            return false;
        }
        s.resize_start.set(s.preview.width());
        true
    }

    /// `offset` is the pointer's travel along the window's x axis since `begin_preview_resize`;
    /// away from the list widens the pane on either side.
    pub fn drag_preview_by(&self, offset: i32) {
        let (start, side) = {
            let s = self.0.borrow();
            (s.resize_start.get(), s.preview_side.get())
        };
        self.set_preview_width(start + side_sign(side) * offset);
    }

    /// Right widens a pane on the right, Left one on the left.
    pub fn nudge_preview(&self, delta: i32) {
        let (width, side) = {
            let s = self.0.borrow();
            (s.preview.width(), s.preview_side.get())
        };
        self.set_preview_width(width + side_sign(side) * delta);
    }

    fn set_preview_width(&self, requested: i32) {
        let queue_tick = {
            let s = self.0.borrow();
            if !s.preview_open.get() || s.preview_closing.get() {
                return;
            }
            let monitor_width = s.window.surface().and_then(|surface| {
                gtk4::prelude::WidgetExt::display(&s.window)
                    .monitor_at_surface(&surface)
                    .map(|monitor| monitor.geometry().width())
            });
            let divider = s.preview_extra.get() - s.preview.width();
            let bound =
                preview_width_bound(monitor_width, s.current_settings.window_size.0, divider);
            let old = s.preview.width();
            // Past the edge the list would move away under the pointer and the drag feed itself (C-108).
            let room = s.own_frame.as_ref().and_then(|frame| frame.pane_room());
            let bound = room.map_or(bound, |room| {
                bound.min(old - s.resize_pending.get() + room.max(0))
            });
            let width = clamp_preview_width(requested, bound);
            if width == old {
                return;
            }
            s.preview.set_width(width);
            s.preview_extra.set(s.preview_extra.get() + width - old);
            s.resize_pending.add(width - old);
            s.resize_dirty.set(true);
            !s.resize_tick_queued.replace(true)
        };
        if queue_tick {
            let c = self.clone();
            let window = self.0.borrow().window.clone();
            window.add_tick_callback(move |_, _| {
                c.0.borrow().resize_tick_queued.set(false);
                c.flush_preview_resize();
                glib::ControlFlow::Break
            });
        }
    }

    /// Sends what the window owes for the width change since the last frame: one call, however
    /// many motions came.
    fn flush_preview_resize(&self) {
        let (delta, backend, client_width) = {
            let s = self.0.borrow();
            let delta = s.resize_pending.take();
            let client = s.preview_client_resize.get() || s.backend.is_none();
            let client_width = client
                .then(|| rest_width(s.current_settings.window_size.0) + s.preview_extra.get());
            (delta, s.backend.clone(), client_width)
        };
        if delta == 0 {
            return;
        }
        if let Some(width) = client_width {
            let s = self.0.borrow();
            s.window.set_default_size(width, s.window.default_height());
        } else if let Some(backend) = backend {
            glib::MainContext::ref_thread_default().spawn_local(async move {
                let outcome = (backend.slide)(delta).await;
                tracing::debug!(delta, ?outcome, "preview resized");
            });
        }
    }

    /// Ends a drag or key sequence: the frame catches up and the width is saved once.
    pub fn end_preview_resize(&self) {
        self.flush_preview_resize();
        let (gsettings, width) = {
            let s = self.0.borrow();
            if !s.resize_dirty.replace(false) {
                return;
            }
            (s.gsettings.clone(), s.preview.width())
        };
        if gsettings.int("preview-width") != width
            && gsettings.set_int("preview-width", width).is_err()
        {
            warn!("preview-width could not be written");
        }
    }

    pub fn close_preview_now(&self) {
        let s = self.0.borrow();
        s.resize_pending.take();
        s.preview_open.set(false);
        s.preview_closing.set(false);
        s.preview_wide.set(false);
        s.preview_reopen.set(false);
        s.preview.collapse_now();
        release_list_width(&s);
        s.preview_toggle.remove_css_class("active");
        update_toggle_tooltip(&s);
        s.preview.cancel_auto_open();
        let current_width = rest_width(s.current_settings.window_size.0);
        s.window
            .set_default_size(current_width, s.window.default_height());
    }

    pub fn handle_key_pressed(
        &self,
        keyval: gdk::Key,
        modifiers: gdk::ModifierType,
    ) -> glib::Propagation {
        let (config, is_comp, dialog_open) = {
            let s = self.0.borrow();
            (s.key_config.clone(), s.is_composing.get(), s.dialog_open)
        };

        if dialog_open || is_comp {
            return glib::Propagation::Proceed;
        }

        // A key the popup receives is the user acting: an Alt pressed now is not the opening's.
        self.0.borrow_mut().cycle_machine.on_key_pressed();
        let action = classify_key(keyval, modifiers, &config, false);
        match action {
            KeyAction::Proceed => glib::Propagation::Proceed,
            KeyAction::Close => {
                self.hide();
                self.search_entry().set_text("");
                glib::Propagation::Stop
            }
            KeyAction::NextItem => {
                self.move_selection_next();
                glib::Propagation::Stop
            }
            KeyAction::PreviousItem => {
                self.move_selection_previous();
                glib::Propagation::Stop
            }
            KeyAction::FirstItem => {
                self.select_first_item();
                glib::Propagation::Stop
            }
            KeyAction::LastItem => {
                self.select_last_item();
                glib::Propagation::Stop
            }
            KeyAction::SelectCurrent { modifiers: mods } => {
                let this = self.clone();
                glib::MainContext::ref_thread_default().spawn_local(async move {
                    this.execute_selection(mods).await;
                });
                glib::Propagation::Stop
            }
            KeyAction::SelectItemKey {
                key,
                modifiers: mods,
            } => {
                // A chord no row holds, or Ctrl+C/X over selected search text, is the entry's own edit key.
                let edits_text = mods.ctrl
                    && !mods.alt
                    && matches!(key, 'c' | 'x')
                    && self.0.borrow().search_entry.selection_bounds().is_some();
                if !edits_text && self.select_by_key_hint(key, mods) {
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                }
            }
            KeyAction::PinItem => {
                self.toggle_pin_selected();
                glib::Propagation::Stop
            }
            KeyAction::DeleteItem => {
                self.delete_selected();
                glib::Propagation::Stop
            }
            KeyAction::MovePinUp | KeyAction::MovePinDown => {
                let selected = match self.0.borrow().selected_target {
                    SelectionTarget::Pin(index) => Some(index),
                    _ => None,
                };
                if let Some(from) = selected {
                    let to = if action == KeyAction::MovePinUp {
                        from.checked_sub(1)
                    } else {
                        Some(from + 1)
                    };
                    if let Some(to) = to {
                        self.move_pin(from, to);
                    }
                }
                glib::Propagation::Stop
            }
            KeyAction::EditItem => {
                // As the button: no editor for images (SCR-02 → States).
                if self
                    .selected_summary()
                    .is_some_and(|item| !item.kinds.image)
                {
                    self.open_editor();
                }
                glib::Propagation::Stop
            }
            KeyAction::CopyExtractedText => {
                if let Some(item) = self
                    .selected_summary()
                    .filter(|item| item.kinds.image && item.ocr_text)
                {
                    copy_to_clipboard(&item.title);
                }
                glib::Propagation::Stop
            }
            KeyAction::TogglePreview => {
                let win = self.window();
                let _ = gtk4::prelude::WidgetExt::activate_action(&win, "win.toggle-preview", None);
                glib::Propagation::Stop
            }
            KeyAction::Clear => {
                let win = self.window();
                let _ = gtk4::prelude::WidgetExt::activate_action(&win, "app.clear", None);
                glib::Propagation::Stop
            }
            KeyAction::ClearAll => {
                let win = self.window();
                let _ = gtk4::prelude::WidgetExt::activate_action(&win, "app.clear-all", None);
                glib::Propagation::Stop
            }
            KeyAction::Preferences => {
                let win = self.window();
                let _ = gtk4::prelude::WidgetExt::activate_action(
                    &win,
                    "app.show-preferences",
                    Some(&"".to_variant()),
                );
                glib::Propagation::Stop
            }
            KeyAction::Quit => {
                let win = self.window();
                let _ = gtk4::prelude::WidgetExt::activate_action(&win, "app.quit", None);
                glib::Propagation::Stop
            }
        }
    }

    pub fn handle_key_released(&self, keyval: gdk::Key) {
        if keyval == gdk::Key::Alt_L || keyval == gdk::Key::Alt_R {
            let outcome = self.0.borrow_mut().cycle_machine.on_alt_released();
            if outcome == CycleOutcome::SelectCurrent {
                let this = self.clone();
                glib::MainContext::ref_thread_default().spawn_local(async move {
                    this.execute_selection(Modifiers::default()).await;
                });
            }
        }
    }

    pub fn on_shortcut_activated(&self) {
        let outcome = self.0.borrow_mut().cycle_machine.on_shortcut_activated();
        match outcome {
            CycleOutcome::NextWithWrap => {
                self.move_selection_next_wrap();
            }
            CycleOutcome::Close => {
                self.hide();
                self.search_entry().set_text("");
            }
            _ => {}
        }
    }

    pub fn move_selection_next(&self) {
        let mut s = self.0.borrow_mut();
        s.keyboard_navigating.set(true);
        let pin_count = s.pins_store.n_items() as usize;
        let hist_count = s.history_store.n_items() as usize;
        let pin_to = s.pin_to;

        let next_target = match s.selected_target {
            SelectionTarget::None => {
                if pin_to == PinTo::Top && pin_count > 0 {
                    SelectionTarget::Pin(0)
                } else if hist_count > 0 {
                    SelectionTarget::History(0)
                } else if pin_count > 0 {
                    SelectionTarget::Pin(0)
                } else {
                    SelectionTarget::Footer(0)
                }
            }
            SelectionTarget::Pin(idx) => {
                if pin_to == PinTo::Top {
                    if idx + 1 < pin_count {
                        SelectionTarget::Pin(idx + 1)
                    } else if hist_count > 0 {
                        SelectionTarget::History(0)
                    } else {
                        SelectionTarget::Footer(0)
                    }
                } else if idx + 1 < pin_count {
                    SelectionTarget::Pin(idx + 1)
                } else {
                    SelectionTarget::Footer(0)
                }
            }
            SelectionTarget::History(idx) => {
                if pin_to == PinTo::Top {
                    if idx + 1 < hist_count {
                        SelectionTarget::History(idx + 1)
                    } else {
                        SelectionTarget::Footer(0)
                    }
                } else if idx + 1 < hist_count {
                    SelectionTarget::History(idx + 1)
                } else if pin_count > 0 {
                    SelectionTarget::Pin(0)
                } else {
                    SelectionTarget::Footer(0)
                }
            }
            SelectionTarget::Footer(idx) => {
                SelectionTarget::Footer(s.footer.next_selectable(idx, true).unwrap_or(idx))
            }
        };

        s.selected_target = next_target;
        drop(s);
        self.apply_selection_target(next_target);
    }

    pub fn move_selection_previous(&self) {
        let mut s = self.0.borrow_mut();
        s.keyboard_navigating.set(true);
        let pin_count = s.pins_store.n_items() as usize;
        let hist_count = s.history_store.n_items() as usize;
        let pin_to = s.pin_to;

        let prev_target = match s.selected_target {
            SelectionTarget::None => SelectionTarget::Footer(0),
            SelectionTarget::Pin(idx) => {
                if pin_to == PinTo::Top {
                    if idx > 0 {
                        SelectionTarget::Pin(idx - 1)
                    } else {
                        SelectionTarget::Pin(0)
                    }
                } else if idx > 0 {
                    SelectionTarget::Pin(idx - 1)
                } else if hist_count > 0 {
                    SelectionTarget::History(hist_count - 1)
                } else {
                    SelectionTarget::Pin(0)
                }
            }
            SelectionTarget::History(idx) => {
                if pin_to == PinTo::Top {
                    if idx > 0 {
                        SelectionTarget::History(idx - 1)
                    } else if pin_count > 0 {
                        SelectionTarget::Pin(pin_count - 1)
                    } else {
                        SelectionTarget::History(0)
                    }
                } else if idx > 0 {
                    SelectionTarget::History(idx - 1)
                } else {
                    SelectionTarget::History(0)
                }
            }
            SelectionTarget::Footer(idx) => {
                if let Some(prev) = s.footer.next_selectable(idx, false) {
                    SelectionTarget::Footer(prev)
                } else if pin_to == PinTo::Bottom && pin_count > 0 {
                    SelectionTarget::Pin(pin_count - 1)
                } else if hist_count > 0 {
                    SelectionTarget::History(hist_count - 1)
                } else if pin_count > 0 {
                    SelectionTarget::Pin(pin_count - 1)
                } else {
                    SelectionTarget::Footer(0)
                }
            }
        };

        s.selected_target = prev_target;
        drop(s);
        self.apply_selection_target(prev_target);
    }

    pub fn select_first_item(&self) {
        let mut s = self.0.borrow_mut();
        s.keyboard_navigating.set(true);
        let pin_count = s.pins_store.n_items() as usize;
        let hist_count = s.history_store.n_items() as usize;
        let pin_to = s.pin_to;

        let target = if pin_to == PinTo::Top {
            if pin_count > 0 {
                SelectionTarget::Pin(0)
            } else if hist_count > 0 {
                SelectionTarget::History(0)
            } else {
                SelectionTarget::Footer(0)
            }
        } else if hist_count > 0 {
            SelectionTarget::History(0)
        } else if pin_count > 0 {
            SelectionTarget::Pin(0)
        } else {
            SelectionTarget::Footer(0)
        };

        s.selected_target = target;
        drop(s);
        self.apply_selection_target(target);
    }

    pub fn select_last_item(&self) {
        let mut s = self.0.borrow_mut();
        s.keyboard_navigating.set(true);
        let pin_count = s.pins_store.n_items() as usize;
        let hist_count = s.history_store.n_items() as usize;
        let pin_to = s.pin_to;

        let target = if pin_to == PinTo::Bottom {
            if pin_count > 0 {
                SelectionTarget::Pin(pin_count - 1)
            } else if hist_count > 0 {
                SelectionTarget::History(hist_count - 1)
            } else {
                SelectionTarget::Footer(0)
            }
        } else if hist_count > 0 {
            SelectionTarget::History(hist_count - 1)
        } else if pin_count > 0 {
            SelectionTarget::Pin(pin_count - 1)
        } else {
            SelectionTarget::Footer(0)
        };

        s.selected_target = target;
        drop(s);
        self.apply_selection_target(target);
    }

    pub fn move_selection_next_wrap(&self) {
        let mut s = self.0.borrow_mut();
        let pin_count = s.pins_store.n_items() as usize;
        let hist_count = s.history_store.n_items() as usize;
        let pin_to = s.pin_to;
        let total_list = pin_count + hist_count;
        if total_list == 0 {
            return;
        }

        let curr_linear = match s.selected_target {
            SelectionTarget::Pin(idx) => {
                if pin_to == PinTo::Top {
                    idx
                } else {
                    hist_count + idx
                }
            }
            SelectionTarget::History(idx) => {
                if pin_to == PinTo::Top {
                    pin_count + idx
                } else {
                    idx
                }
            }
            SelectionTarget::Footer(_) | SelectionTarget::None => 0,
        };

        let next_linear = (curr_linear + 1) % total_list;

        let next_target = if pin_to == PinTo::Top {
            if next_linear < pin_count {
                SelectionTarget::Pin(next_linear)
            } else {
                SelectionTarget::History(next_linear - pin_count)
            }
        } else if next_linear < hist_count {
            SelectionTarget::History(next_linear)
        } else {
            SelectionTarget::Pin(next_linear - hist_count)
        };

        s.selected_target = next_target;
        drop(s);
        self.apply_selection_target(next_target);
    }

    /// Whether a row holds `key`; it is then selected.
    pub fn select_by_key_hint(&self, key: char, modifiers: Modifiers) -> bool {
        let (pin_rows, history_rows) = {
            let s = self.0.borrow();
            let mut pr = Vec::new();
            let mut hr = Vec::new();
            for i in 0..s.pins_store.n_items() {
                if let Some(r) = s.pins_store.item(i).and_downcast::<RowObject>() {
                    pr.push((i as usize, r));
                }
            }
            for i in 0..s.history_store.n_items() {
                if let Some(r) = s.history_store.item(i).and_downcast::<RowObject>() {
                    hr.push((i as usize, r));
                }
            }
            (pr, hr)
        };

        let target_found = pin_rows
            .iter()
            .find_map(|(idx, r)| {
                if r.pin_char().map(|c| c.to_ascii_lowercase()) == Some(key) {
                    Some(SelectionTarget::Pin(*idx))
                } else {
                    None
                }
            })
            .or_else(|| {
                history_rows.iter().find_map(|(idx, r)| {
                    if r.key_hint_digit() == Some(key) {
                        Some(SelectionTarget::History(*idx))
                    } else {
                        None
                    }
                })
            });

        if let Some(target) = target_found {
            self.0.borrow_mut().selected_target = target;
            self.apply_selection_target(target);

            let this = self.clone();
            glib::timeout_add_local_once(Duration::from_millis(50), move || {
                glib::MainContext::ref_thread_default().spawn_local(async move {
                    this.execute_selection(modifiers).await;
                });
            });
        }
        target_found.is_some()
    }

    pub async fn flush_search_if_pending(&self) {
        let pending = {
            let mut s = self.0.borrow_mut();
            s.search_controller.take_pending()
        };
        if let Some((job, job_tx, rx)) = pending {
            info!("pending search flushed before selection");
            if job_tx.send(job).await.is_ok() {
                if let Ok(res) = rx.recv().await {
                    self.apply_search_results(res);
                }
            }
        }
    }

    pub async fn execute_selection(&self, modifiers: Modifiers) {
        let started = crate::timing::enabled().then(std::time::Instant::now);
        // 1. Flush pending search (D19)
        self.flush_search_if_pending().await;

        let (target, query, pbd, rfd, reader, backend, target_info) = {
            let s = self.0.borrow();
            (
                s.selected_target,
                s.search_entry.text().to_string(),
                s.current_settings.paste_by_default,
                s.current_settings.remove_formatting_by_default,
                s.reader.clone(),
                s.backend.clone(),
                s.target.clone(),
            )
        };

        // If footer is selected:
        if let SelectionTarget::Footer(idx) = target {
            match idx {
                0 => {
                    // Clear / Clear all
                    let win = self.window();
                    let action = match clear::determine_clear_kind(modifiers.shift) {
                        clear::ClearKind::ClearAll => "app.clear-all",
                        clear::ClearKind::Clear => "app.clear",
                    };
                    let _ = gtk4::prelude::WidgetExt::activate_action(&win, action, None);
                }
                3 => {
                    // Quit
                    let win = self.window();
                    let _ = gtk4::prelude::WidgetExt::activate_action(&win, "app.quit", None);
                }
                1 => {
                    let win = self.window();
                    let _ = gtk4::prelude::WidgetExt::activate_action(
                        &win,
                        "app.show-preferences",
                        Some(&"".to_variant()),
                    );
                }
                2 => {
                    let win = self.window();
                    let _ = gtk4::prelude::WidgetExt::activate_action(&win, "app.show-about", None);
                }
                _ => {}
            }
            return;
        }

        let all_rows = {
            let s = self.0.borrow();
            let mut rows = Vec::new();
            for i in 0..s.pins_store.n_items() {
                if let Some(r) = s.pins_store.item(i).and_downcast::<RowObject>() {
                    rows.push(r);
                }
            }
            for i in 0..s.history_store.n_items() {
                if let Some(r) = s.history_store.item(i).and_downcast::<RowObject>() {
                    rows.push(r);
                }
            }
            rows
        };

        let decision = decide_selection(target, &all_rows, &query, modifiers, pbd, rfd);

        match decision {
            SelectionDecision::Item { id, action } => {
                info!(?target, id, ?action, "selection decided");
                let Some(reader) = reader else {
                    warn!(id, "selection dropped: no store reader");
                    return;
                };
                // Set clipboard while popup still has focus (§2.2 F)
                if !write_back(&reader, id, action.plain).await {
                    warn!(id, "selection dropped: item not loaded");
                    return;
                }

                let overrides = self.0.borrow().current_settings.paste_key_overrides.clone();
                let combo = choose_combo(&target_info, &overrides);
                let paste = backend
                    .filter(|_| action.paste && target_info.token.0 != 0)
                    .map(|b| (b.paste)(&target_info, combo));

                self.hide();

                // Deliver paste if requested
                if action.paste {
                    let outcome = match paste {
                        Some(paste) => Some(paste.await),
                        None => None,
                    };

                    info!(
                        ?outcome,
                        ?combo,
                        token = target_info.token.0,
                        "paste delivery"
                    );
                    if let (Some(started), Some(result)) = (started, outcome) {
                        info!(
                            result = ?result,
                            us = started.elapsed().as_micros() as u64,
                            "timing paste"
                        );
                    }
                    let delivery = decide_paste_delivery(outcome, target_info.token.0 != 0);
                    if delivery == PasteDelivery::NotifyFailed {
                        self.trigger_paste_failed_notification();
                    }
                }

                self.search_entry().set_text("");
            }
            SelectionDecision::CopyQuery { query } => {
                info!(?target, "selection decided: copy query");
                let provider = CoppyContentProvider::for_query(&query);
                let display = gdk::Display::default();
                if let Some(disp) = display {
                    let _ = disp.clipboard().set_content(Some(&provider));
                }

                self.hide();
                self.search_entry().set_text("");
            }
            SelectionDecision::None => info!(?target, "selection decided: nothing"),
        }
    }

    /// The preview's *Copy image*: the item's own write-back, and the popup stays open as for
    /// *Copy text* (C-088).
    pub async fn copy_item(&self, id: i64) {
        let reader = self.0.borrow().reader.clone();
        let Some(reader) = reader else {
            warn!(id, "copy dropped: no store reader");
            return;
        };
        if !write_back(&reader, id, false).await {
            warn!(id, "copy dropped: item not loaded");
        }
    }

    pub fn trigger_paste_failed_notification(&self) {
        let (sink, app) = {
            let s = self.0.borrow();
            (s.notification_sink.clone(), s.app.clone())
        };
        if let Some(sink) = sink {
            sink("paste-failed", "Copied — press Ctrl+V to paste");
        } else if let Some(app) = app {
            send_paste_failed_notification(&app);
        }
    }

    /// Moves the pin at `from` to `to` through the store worker, only while no query filters the
    /// pins (Maccy `History.movePin`); the moved row stays selected (TASK-2.3.2-R8).
    pub fn move_pin(&self, from: usize, to: usize) {
        let (worker, id) = {
            let s = self.0.borrow();
            let len = s.pins_store.n_items() as usize;
            if !s.search_entry.text().is_empty() || from >= len || to >= len || from == to {
                return;
            }
            let id = s
                .pins_store
                .item(from as u32)
                .and_downcast::<RowObject>()
                .map(|row| row.id());
            (s.worker.clone(), id)
        };
        let (Some(worker), Some(id)) = (worker, id) else {
            return;
        };
        self.0.borrow().pending_pin_select.set(Some(id));
        glib::spawn_future_local(async move {
            if let Err(error) = worker.move_pin(from, to).await {
                tracing::warn!(kind = error.kind(), "pin move failed");
            }
        });
    }

    /// A pin drag began or ended; a focus lost meanwhile closes the popup only once it ends.
    pub fn on_pin_drag(&self, dragging: bool) {
        tracing::debug!(dragging, "pin drag");
        self.0.borrow().pin_dragging.set(dragging);
        if !dragging && !self.window().is_active() {
            let this = self.clone();
            // The drop's own focus return lands after the drag's end.
            glib::timeout_add_local_once(Duration::from_millis(200), move || {
                if !this.window().is_active() {
                    this.on_active_changed(false);
                }
            });
        }
    }

    /// The app places this popup itself, and `backend` serves every opening that brings none.
    #[cfg(feature = "kde")]
    pub fn set_own_frame(&self, frame: Rc<dyn OwnFrame>, backend: BackendInvoker) {
        let window = {
            let mut s = self.0.borrow_mut();
            s.own_frame = Some(frame.clone());
            s.home_backend = Some(backend);
            s.window.clone()
        };
        layer::follow_size(&window, Rc::new(move || frame.fit()));
        layer::resize_by_edges(self);
    }

    /// *Clear*'s way to empty the clipboard where GTK's own would not last (C-114).
    #[cfg(feature = "kde")]
    pub fn set_clipboard_emptier(&self, empty: EmptyClipboardFn) {
        self.0.borrow_mut().empty_clipboard = Some(empty);
    }

    fn own_frame(&self) -> Option<Rc<dyn OwnFrame>> {
        self.0.borrow().own_frame.clone()
    }

    /// Before the popup is shown: its first frame is at its place.
    fn place_own_frame(&self) {
        let Some(frame) = self.own_frame() else {
            return;
        };
        let (request, pointer) = {
            let s = self.0.borrow();
            (
                s.current_settings.present_request.clone(),
                s.open_pointer.get(),
            )
        };
        // The output decides how tall the popup may be, and its height where it goes.
        frame.place(&request, pointer);
        self.update_window_height();
        frame.place(&request, pointer);
    }

    fn grab_frame(&self, grab: Grab, at: (f64, f64)) {
        if let Some(frame) = self.own_frame() {
            frame.grab(grab, at);
        }
    }

    fn drag_frame(&self, to: (f64, f64)) {
        if let Some(frame) = self.own_frame() {
            frame.drag(to);
        }
    }

    /// Ends a drag; a new size is saved (§5.9), a new place goes out through `moved_events`.
    fn release_frame(&self) {
        let Some(Released::Resized { width, height }) =
            self.own_frame().and_then(|frame| frame.release())
        else {
            return;
        };
        let (gsettings, (old_width, old_height)) = {
            let s = self.0.borrow();
            (s.gsettings.clone(), s.current_settings.window_size)
        };
        let empty_viewport = self.0.borrow().empty_viewport.get();
        let size = (
            width.map_or(old_width, |width| width - 2 * LIST_MARGIN),
            height.map_or(old_height, |height| height + empty_viewport),
        );
        self.0.borrow_mut().current_settings.window_size = size;
        if gsettings.set("window-size", size).is_err() {
            warn!("window-size could not be written");
        }
        self.update_window_height();
    }

    /// The background drag began a compositor move, or the move ended (`PopupMoved`); Mutter's
    /// grab takes the keyboard, so a focus lost meanwhile closes the popup only once it ends.
    pub fn on_window_move(&self, moving: bool) {
        tracing::debug!(moving, "window move");
        self.0.borrow().window_moving.set(moving);
        if !moving && !self.window().is_active() {
            let this = self.clone();
            glib::timeout_add_local_once(Duration::from_millis(200), move || {
                if !this.window().is_active() {
                    this.on_active_changed(false);
                }
            });
        }
    }

    /// A pinned row dropped on another pinned row (TASK-2.3.2-R8).
    pub fn drop_pin(&self, dragged: i64, target: i64, after: bool) {
        let (from, onto) = {
            let s = self.0.borrow();
            let index_of = |id: i64| {
                (0..s.pins_store.n_items()).find(|&i| {
                    s.pins_store
                        .item(i)
                        .and_downcast::<RowObject>()
                        .is_some_and(|row| row.id() == id)
                })
            };
            (index_of(dragged), index_of(target))
        };
        if let (Some(from), Some(onto)) = (from, onto) {
            if let Some(to) = list::drop_index(from as usize, onto as usize, after) {
                self.move_pin(from as usize, to);
            }
        }
    }

    /// The selected row's summary, when a row (not a footer item) is selected.
    pub fn selected_summary(&self) -> Option<coppy_core::store::Summary> {
        let s = self.0.borrow();
        let id = match s.selected_target {
            SelectionTarget::Pin(idx) => s.pins_store.item(idx as u32),
            SelectionTarget::History(idx) => s.history_store.item(idx as u32),
            _ => None,
        }
        .and_downcast::<RowObject>()?
        .id();
        s.current_snapshot
            .as_ref()?
            .rows
            .iter()
            .find(|r| r.id == id)
            .cloned()
    }

    pub fn toggle_pin_selected(&self) {
        let (worker, target, all_rows) = {
            let s = self.0.borrow();
            (
                s.worker.clone(),
                s.selected_target,
                s.all_row_objects.clone(),
            )
        };
        let Some(worker) = worker else {
            return;
        };
        match target {
            SelectionTarget::Pin(idx) => {
                let pin_rows: Vec<_> = all_rows.into_iter().filter(|r| r.is_pinned()).collect();
                if let Some(row) = pin_rows.get(idx) {
                    let id = row.id();
                    let worker = worker.clone();
                    glib::spawn_future_local(async move {
                        let _ = worker.unpin(id).await;
                    });
                    self.search_entry().set_text("");
                }
            }
            SelectionTarget::History(idx) => {
                let hist_rows: Vec<_> = all_rows.into_iter().filter(|r| !r.is_pinned()).collect();
                if let Some(row) = hist_rows.get(idx) {
                    let id = row.id();
                    let worker = worker.clone();
                    glib::spawn_future_local(async move {
                        let _ = worker.pin(id).await;
                    });
                    self.search_entry().set_text("");
                }
            }
            _ => {}
        }
    }

    pub fn delete_selected(&self) {
        let (worker, target, all_rows) = {
            let s = self.0.borrow();
            (
                s.worker.clone(),
                s.selected_target,
                s.all_row_objects.clone(),
            )
        };
        let Some(worker) = worker else {
            return;
        };
        let id_opt = match target {
            SelectionTarget::Pin(idx) => {
                let pin_rows: Vec<_> = all_rows.into_iter().filter(|r| r.is_pinned()).collect();
                pin_rows.get(idx).map(|r| r.id())
            }
            SelectionTarget::History(idx) => {
                let hist_rows: Vec<_> = all_rows.into_iter().filter(|r| !r.is_pinned()).collect();
                hist_rows.get(idx).map(|r| r.id())
            }
            _ => None,
        };
        if let Some(id) = id_opt {
            let worker = worker.clone();
            glib::spawn_future_local(async move {
                let _ = worker.delete(id).await;
            });
        }
    }

    #[allow(dead_code)] // display tests open without a target; production uses the token path
    pub async fn open(&self, backend: Option<&GnomePopup>, gsettings: &gio::Settings) {
        let default_target = Target {
            token: FocusToken(0),
            app_id: String::new(),
            wm_class: String::new(),
            is_terminal: false,
        };
        self.open_with_target(
            backend.map(|b| BackendInvoker::from_gnome(b.clone())),
            default_target,
            false,
            gsettings,
        )
        .await;
    }

    pub async fn open_with_target(
        &self,
        backend: Option<BackendInvoker>,
        target: Target,
        alt_held: bool,
        gsettings: &gio::Settings,
    ) {
        self.open_with_target_at(backend, target, alt_held, gsettings, None)
            .await;
    }

    /// The pointer of the shortcut event that opens the popup next; it is what the cursor mode places by.
    pub fn set_pointer_hint(&self, pointer: (i32, i32)) {
        self.0.borrow().pointer_hint.set(Some(pointer));
    }

    /// `request` overrides the configured placement for a panel-icon click (TASK-3.2.4).
    pub async fn open_with_target_at(
        &self,
        backend: Option<BackendInvoker>,
        target: Target,
        alt_held: bool,
        gsettings: &gio::Settings,
        request: Option<PresentRequest>,
    ) {
        self.apply_settings(gsettings);
        let backend = backend.or_else(|| self.0.borrow().home_backend.clone());
        {
            let mut s = self.0.borrow_mut();
            s.backend = backend.clone();
            s.target = target;
            s.cycle_machine = ShortcutCycleMachine::new(alt_held);
            if let Some(request) = request {
                s.current_settings.present_request = request;
            }
            s.open_pointer.set(s.pointer_hint.take());
        }
        // Outside the borrow: clearing a non-empty field emits `search-changed` synchronously.
        self.search_entry().set_text("");

        self.close_preview_now();
        {
            let s = self.0.borrow();
            s.preview.auto_open.borrow_mut().on_popup_shown(None);
        }

        self.refresh_list();
        {
            let s = self.0.borrow();
            let rows = s
                .current_snapshot
                .as_ref()
                .map_or(0, |snap| snap.rows.len());
            // check-popup.sh reads this line to prove the fixture reached the popup.
            tracing::debug!(rows, "popup opened");
        }

        self.place_own_frame();
        let window = self.window();
        window.present();

        if let Some(ref b) = backend {
            let (mut req, degraded) = {
                let s = self.0.borrow();
                (
                    s.current_settings.present_request.clone(),
                    s.placement_degraded,
                )
            };
            let acts_as_center = matches!(
                req.position,
                PopupPosition::Cursor | PopupPosition::Window | PopupPosition::LastPosition
            );
            if degraded && acts_as_center {
                req.position = PopupPosition::Center;
            }
            let outcome = (b.present)(&req).await;
            if let Some(read) = &b.work_areas {
                let areas = read().await.unwrap_or_default();
                self.0.borrow_mut().work_areas = areas;
            }
            match outcome {
                PresentOutcome::Placed => {}
                PresentOutcome::Degraded => {
                    info!(position = ?req.position, "popup placement degraded; falling back to center");
                    if acts_as_center && req.position != PopupPosition::Center {
                        self.0.borrow_mut().placement_degraded = true;
                        req.position = PopupPosition::Center;
                        let _ = (b.present)(&req).await;
                    }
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

    /// Focus loss closes the popup (SCR-01, §5.9) unless a dialog is open; a change that
    /// arrives while the state is borrowed is retried from an idle, never dropped
    /// (TASK-2.3.2-R2).
    pub fn on_active_changed(&self, active: bool) {
        let Ok(mut s) = self.0.try_borrow_mut() else {
            let this = self.clone();
            glib::idle_add_local_once(move || this.on_active_changed(active));
            return;
        };
        tracing::debug!(
            active,
            dragging = s.pin_dragging.get(),
            "popup active changed"
        );
        if active {
            s.was_active = true;
            // The keyboard comes back when the grab ends; a release the bridge never reports
            // (no `PopupMoved`) must not leave the popup open for good.
            let button_held = gtk4::prelude::WidgetExt::display(&s.window)
                .default_seat()
                .and_then(|seat| seat.pointer())
                .is_some_and(|pointer| {
                    pointer
                        .modifier_state()
                        .contains(gdk::ModifierType::BUTTON1_MASK)
                });
            if !button_held {
                s.window_moving.set(false);
            }
        } else if s.was_active
            && !s.dialog_open
            && !s.pin_dragging.get()
            && !s.window_moving.get()
            && !s.menu_returning.get()
        {
            // The preview text's context menu takes the focus without the user leaving (C-075):
            // the popup closes only if it is still unfocused once the menu has gone.
            if let Some(menu) = open_popover(s.window.upcast_ref()) {
                drop(s);
                if menu_is_watched(&menu) {
                    return;
                }
                let this = self.clone();
                let focus = gtk4::EventControllerFocus::new();
                focus.set_name(Some(MENU_FOCUS_WATCH));
                let this_focus = self.clone();
                focus.connect_leave(move |controller| {
                    if let Some(menu) = controller.widget().and_downcast::<gtk4::Popover>() {
                        this_focus.menu_focus_left(&menu);
                    }
                });
                menu.add_controller(focus.clone());
                let handler = Rc::new(RefCell::new(None));
                let handler_in = handler.clone();
                let id = menu.connect_closed(move |menu| {
                    if let Some(id) = handler_in.take() {
                        menu.disconnect(id);
                    }
                    menu.remove_controller(&focus);
                    this.menu_closed();
                });
                handler.replace(Some(id));
                return;
            }
            s.was_active = false;
            drop(s);
            self.hide();
        }
    }

    /// The popup closes if the focus went elsewhere with the menu; KWin 6.3 gives it back a moment after
    /// taking it, so there it is looked at later. GTK leaves its own focus in the closed menu, where no
    /// key reaches the popup (C-109).
    fn menu_closed(&self) {
        if !self.window().is_visible() {
            return;
        }
        self.focus_search_entry();
        self.0.borrow().menu_returning.set(true);
        let this = self.clone();
        let check = move || {
            this.0.borrow().menu_returning.set(false);
            if !window_is_active(this.window().upcast_ref()) {
                this.on_active_changed(false);
            }
        };
        if self.own_frame().is_some() {
            glib::timeout_add_local_once(MENU_RETURN, check);
        } else {
            glib::idle_add_local_once(check);
        }
    }

    /// A menu that kept its surface after the focus went to another window would hold the popup
    /// open for good: close it, and its `closed` handler re-checks the popup (TASK-5.1.1).
    pub(crate) fn menu_focus_left(&self, menu: &gtk4::Popover) {
        let this = self.clone();
        let menu = menu.clone();
        glib::idle_add_local_once(move || {
            if menu.is_mapped() && !window_is_active(this.window().upcast_ref()) {
                menu.popdown();
            }
        });
    }

    #[allow(dead_code)]
    /// The bridge has answered `Degraded` since start-up (§15 item 21, DR-09).
    pub fn placement_degraded(&self) -> bool {
        self.0.borrow().placement_degraded
    }

    pub fn hide(&self) {
        self.close_preview_now();
        {
            let mut s = self.0.borrow_mut();
            s.preview.cancel_auto_open();
            s.preview.auto_open.borrow_mut().on_popup_hidden();
            s.preview_parked.set(false);
            s.footer.update_shift_state(false);
            s.window_moving.set(false);
            s.menu_returning.set(false);
        }
        let win = self.window();
        win.set_visible(false);
    }

    #[allow(dead_code)]
    pub fn set_pin_to(&self, pin_to: PinTo) {
        self.0.borrow_mut().pin_to = pin_to;
        self.refresh_list();
    }
}

/// The two match-highlight colours as the app stylesheet defines them, so no hex lives in Rust
/// (DESIGN-RULES; TASK-2.3.2 → the match highlight colour stays in the stylesheet).
#[allow(deprecated)] // GTK 4.14 offers no other way to read a named colour (DESIGN-RULES).
fn stylesheet_match_colors(widget: &impl IsA<gtk4::Widget>) -> Option<(gdk::RGBA, gdk::RGBA)> {
    let style = widget.as_ref().style_context();
    Some((
        style.lookup_color("coppy_match_highlight")?,
        style.lookup_color("coppy_on_match_highlight")?,
    ))
}

#[cfg(test)]
mod rest_width_tests {
    use super::*;

    /// A window asked for less than its content needs is shrunk by the difference after the shell
    /// widened it, and grows back as the pane fills (C-079).
    #[test]
    fn the_rest_width_is_the_list_column_plus_its_margins() {
        assert_eq!(rest_width(450), 460);
        assert_eq!(rest_width(200), 210);
        assert_eq!(rest_width(100), 210, "the 200 px floor holds");
    }
}
