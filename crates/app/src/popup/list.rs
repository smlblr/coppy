//! Row objects, shared factory, selection model and list views (TASK-2.3.2; SCR-01).

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::ops::Range;
use std::rc::Rc;

use coppy_core::order::PinTo;
use coppy_core::search::SearchHit;
use coppy_core::store::Summary;
use coppy_desktop::store_worker::StoreReaderHandle;
use glib::subclass::prelude::*;
use gtk4::gdk::RGBA;
use gtk4::glib;
use gtk4::prelude::*;

use super::row::{
    build_highlight_attributes, cut_display_title, format_key_hint, parse_hex_color,
    row_accessible_label, thumbnail_size,
};
use super::settings::HighlightMatch;

/// Target of selection within the unified selection model (SCR-01; C-021).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionTarget {
    Pin(usize),
    History(usize),
    Footer(usize),
    None,
}

/// Decides which row should be selected initially after a search or snapshot load (C-021; §5.6).
///
/// - Empty query: selects the first unpinned row (if available, else first pin).
/// - Non-empty query with pin-to=top: selects the first visible row (matching pin if present, else first unpinned match).
/// - Non-empty query with pin-to=bottom: selects the first unpinned match (if present, else first matching pin).
pub fn decide_initial_selection(
    is_empty_query: bool,
    pin_count: usize,
    history_count: usize,
    pin_to: PinTo,
) -> SelectionTarget {
    if pin_count == 0 && history_count == 0 {
        return SelectionTarget::None;
    }
    if is_empty_query {
        if history_count > 0 {
            SelectionTarget::History(0)
        } else {
            SelectionTarget::Pin(0)
        }
    } else {
        match pin_to {
            PinTo::Top => {
                if pin_count > 0 {
                    SelectionTarget::Pin(0)
                } else {
                    SelectionTarget::History(0)
                }
            }
            PinTo::Bottom => {
                if history_count > 0 {
                    SelectionTarget::History(0)
                } else {
                    SelectionTarget::Pin(0)
                }
            }
        }
    }
}

/// Internal state for a RowObject.
#[derive(Default)]
pub struct RowItemData {
    pub id: i64,
    pub title: String,
    pub display_title: String,
    pub pin: Option<String>,
    pub pin_char: Option<char>,
    pub key_hint_digit: Option<char>,
    pub has_image: bool,
    pub swatch: Option<RGBA>,
    pub ranges: Vec<Range<usize>>,
    pub is_selected: bool,
    pub app_id: Option<String>,
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct RowObject {
        pub data: RefCell<RowItemData>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for RowObject {
        const NAME: &'static str = "CoppyRowObject";
        type Type = super::RowObject;
    }

    impl ObjectImpl for RowObject {
        fn signals() -> &'static [glib::subclass::Signal] {
            static SIGNALS: std::sync::OnceLock<Vec<glib::subclass::Signal>> =
                std::sync::OnceLock::new();
            SIGNALS.get_or_init(|| vec![glib::subclass::Signal::builder("changed").build()])
        }
    }
}

glib::wrapper! {
    pub struct RowObject(ObjectSubclass<imp::RowObject>);
}

impl RowObject {
    pub fn new(summary: &Summary, pin_char: Option<char>, show_swatch: bool) -> Self {
        let obj: Self = glib::Object::builder().build();
        let display_title = cut_display_title(&summary.title);
        let has_image = summary.kinds.image;
        let swatch = if show_swatch && !has_image {
            parse_hex_color(&summary.title)
        } else {
            None
        };

        let data = RowItemData {
            id: summary.id,
            title: summary.title.clone(),
            display_title,
            pin: summary.pin.clone(),
            pin_char,
            key_hint_digit: None,
            has_image,
            swatch,
            ranges: Vec::new(),
            is_selected: false,
            app_id: summary.application.clone(),
        };
        *obj.imp().data.borrow_mut() = data;
        obj
    }

    pub fn id(&self) -> i64 {
        self.imp().data.borrow().id
    }

    pub fn is_pinned(&self) -> bool {
        self.imp().data.borrow().pin.is_some()
    }

    pub fn pin(&self) -> Option<String> {
        self.imp().data.borrow().pin.clone()
    }

    // A recycled row widget is not bound again when the same object is spliced back, so a
    // change is announced for the bound widget to redraw (MC-20, 2026-10-20).
    fn emit_changed(&self) {
        self.emit_by_name::<()>("changed", &[]);
    }

    pub fn set_selected(&self, selected: bool) {
        let changed =
            std::mem::replace(&mut self.imp().data.borrow_mut().is_selected, selected) != selected;
        if changed {
            self.emit_changed();
        }
    }

    pub fn is_selected(&self) -> bool {
        self.imp().data.borrow().is_selected
    }

    pub fn pin_char(&self) -> Option<char> {
        self.imp().data.borrow().pin_char
    }

    pub fn set_key_hint_digit(&self, digit: Option<char>) {
        let changed =
            std::mem::replace(&mut self.imp().data.borrow_mut().key_hint_digit, digit) != digit;
        if changed {
            self.emit_changed();
        }
    }

    pub fn key_hint_digit(&self) -> Option<char> {
        self.imp().data.borrow().key_hint_digit
    }

    pub fn set_ranges(&self, ranges: Vec<Range<usize>>) {
        let changed = {
            let mut data = self.imp().data.borrow_mut();
            let changed = data.ranges != ranges;
            data.ranges = ranges;
            changed
        };
        if changed {
            self.emit_changed();
        }
    }

    pub fn title(&self) -> String {
        self.imp().data.borrow().title.clone()
    }

    pub fn display_title(&self) -> String {
        self.imp().data.borrow().display_title.clone()
    }

    pub fn ranges(&self) -> Vec<Range<usize>> {
        self.imp().data.borrow().ranges.clone()
    }
}

/// Swatch predicate: true if title parses as a hex color swatch (§5.13 D7).
#[allow(dead_code)]
pub fn is_swatch_title(title: &str) -> bool {
    parse_hex_color(title).is_some()
}

/// Separates and orders pinned and unpinned rows strictly following the hits order (§5.6).
pub fn order_search_rows(
    all_rows: &[RowObject],
    hits: &[SearchHit],
) -> (Vec<RowObject>, Vec<RowObject>) {
    let obj_map: std::collections::HashMap<i64, &RowObject> =
        all_rows.iter().map(|r| (r.id(), r)).collect();

    let mut pin_rows = Vec::new();
    let mut history_rows = Vec::new();

    for hit in hits {
        if let Some(obj) = obj_map.get(&hit.id) {
            obj.set_ranges(hit.ranges.clone());
            if obj.is_pinned() {
                pin_rows.push((*obj).clone());
            } else {
                history_rows.push((*obj).clone());
            }
        }
    }

    (pin_rows, history_rows)
}

/// Assigns 1..=9 digit key hints to visible unpinned rows (§5.5).
/// The tenth row and beyond get None. A row with a pin (or empty pin "") gets None.
pub fn assign_key_hints(history_rows: &[RowObject]) {
    let mut unpinned = 0u32;
    for row in history_rows {
        if row.is_pinned() || unpinned >= 9 {
            row.set_key_hint_digit(None);
        } else {
            unpinned += 1;
            row.set_key_hint_digit(char::from_digit(unpinned, 10));
        }
    }
}

pub type RowClickCallback = std::rc::Rc<dyn Fn(&RowObject, coppy_core::select::Modifiers)>;

/// Where a pin dropped on the upper (`after` false) or lower half of the pin at `onto` lands,
/// as the index `History::move_pin` takes; `None` when it does not move (TASK-2.3.2-R8).
pub fn drop_index(from: usize, onto: usize, after: bool) -> Option<usize> {
    let slot = onto + usize::from(after);
    let to = if slot > from { slot - 1 } else { slot };
    (to != from).then_some(to)
}
pub type RowHoverCallback = std::rc::Rc<dyn Fn(&RowObject)>;

#[derive(Clone)]
pub struct RowCallbacks {
    pub on_click: RowClickCallback,
    pub on_hover: RowHoverCallback,
    /// A pinned row (its id) dropped on another pinned row, below its middle when `after`.
    pub on_pin_drop: std::rc::Rc<dyn Fn(i64, i64, bool)>,
    /// A pin drag began (`true`) or ended.
    pub on_pin_drag: std::rc::Rc<dyn Fn(bool)>,
}

/// The `.desktop` entry's icon for an application id (§15 item 16).
pub fn app_gicon(app_id: &str) -> Option<gtk4::gio::Icon> {
    use gtk4::gio::prelude::AppInfoExt;
    gtk4::gio::DesktopAppInfo::new(&format!("{app_id}.desktop")).and_then(|info| info.icon())
}

/// The `.desktop` entry's name, else the raw id (§15 item 16).
pub fn app_display_name(app_id: &str) -> String {
    use gtk4::gio::prelude::AppInfoExt;
    gtk4::gio::DesktopAppInfo::new(&format!("{app_id}.desktop"))
        .map(|info| info.name().to_string())
        .unwrap_or_else(|| app_id.to_string())
}

/// What every bound row reads at bind time: settings that may change between openings, the
/// popup's reader for thumbnails, and the thumbnail cache (TASK-2.3.2-R2).
#[derive(Default)]
pub struct RowContext {
    pub reader: RefCell<Option<StoreReaderHandle>>,
    pub highlight_match: Cell<HighlightMatch>,
    /// `coppy_match_highlight` / `coppy_on_match_highlight` read from the stylesheet.
    pub match_colors: Cell<Option<(RGBA, RGBA)>>,
    pub show_app_icons: Cell<bool>,
    pub image_max_height: Cell<u32>,
    thumbnails: RefCell<VecDeque<(i64, gtk4::gdk::Texture)>>,
    decode_slot: super::preview::DecodeSlot,
}

/// Decoded thumbnails kept per item id; a bound keeps memory inside §14's RSS budget.
const THUMBNAIL_CACHE: usize = 64;

impl RowContext {
    /// Thumbnails are cached at the height they were decoded for, so a new height drops them;
    /// the rows already listed kept the old size until a restart (TASK-3.3.3-R1). Returns whether
    /// the height changed, so the rows can be bound again.
    pub fn set_image_max_height(&self, height: u32) -> bool {
        let changed = self.image_max_height.replace(height) != height;
        if changed {
            self.thumbnails.borrow_mut().clear();
        }
        changed
    }

    fn cached_thumbnail(&self, id: i64) -> Option<gtk4::gdk::Texture> {
        self.thumbnails
            .borrow()
            .iter()
            .find(|(cached, _)| *cached == id)
            .map(|(_, texture)| texture.clone())
    }

    fn store_thumbnail(&self, id: i64, texture: gtk4::gdk::Texture) {
        let mut cache = self.thumbnails.borrow_mut();
        cache.retain(|(cached, _)| *cached != id);
        cache.push_back((id, texture));
        while cache.len() > THUMBNAIL_CACHE {
            cache.pop_front();
        }
    }
}

/// Decodes a thumbnail off the GTK thread: only a checked PNG/JPEG under the preview cap, scaled
/// while decoding to fit `max_w` × `max_h` (DESIGN-LAYOUT → Row; SCR-01 → History list).
fn decode_thumbnail(bytes: Vec<u8>, max_w: u32, max_h: u32) -> Option<gtk4::gdk::Texture> {
    let super::preview::ImageDecision::Decode { width, height } =
        super::preview::decide_image_decode(&bytes)
    else {
        return None;
    };
    let (tw, th) = thumbnail_size(width, height, max_w, max_h);
    let input = super::preview::decoder_input(bytes)?;
    let stream = gtk4::gio::MemoryInputStream::from_bytes(&glib::Bytes::from_owned(input));
    let pixbuf = gtk4::gdk_pixbuf::Pixbuf::from_stream_at_scale(
        &stream,
        tw as i32,
        th as i32,
        true,
        None::<&gtk4::gio::Cancellable>,
    )
    .ok()?;
    let format = if pixbuf.has_alpha() {
        gtk4::gdk::MemoryFormat::R8g8b8a8
    } else {
        gtk4::gdk::MemoryFormat::R8g8b8
    };
    let texture = gtk4::gdk::MemoryTexture::new(
        pixbuf.width(),
        pixbuf.height(),
        format,
        &pixbuf.read_pixel_bytes(),
        pixbuf.rowstride() as usize,
    );
    Some(texture.upcast())
}

/// `sizes.list-row-height`, `sizes.app-icon` and `spacing.sm` (DESIGN-TOKENS).
pub const ROW_HEIGHT: i32 = 28;
const APP_ICON_SIZE: i32 = 18;
const THUMBNAIL_GAP: i32 = 5;

/// Creates a shared `GtkSignalListItemFactory` for both pins and history rows.
pub fn create_row_factory(
    ctx: Rc<RowContext>,
    callbacks: Option<RowCallbacks>,
) -> gtk4::SignalListItemFactory {
    let factory = gtk4::SignalListItemFactory::new();

    factory.connect_setup(move |_, obj| {
        let Some(list_item) = obj.downcast_ref::<gtk4::ListItem>() else {
            return;
        };
        let container = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .css_classes(["row-item", "history-row"])
            .height_request(ROW_HEIGHT)
            .build();

        let icon = gtk4::Image::builder()
            .pixel_size(APP_ICON_SIZE)
            .css_classes(["app-icon"])
            .visible(false)
            .build();
        container.append(&icon);

        // Optional swatch or thumbnail
        // The swatch's fill is the item's colour — content, not style — so it is drawn, not
        // styled (DESIGN-RULES; §5.13 D7).
        let swatch_box = gtk4::DrawingArea::builder()
            .width_request(12)
            .height_request(12)
            // A CSS margin would come out of the 12 px request (TASK-2.3.2-R7).
            .margin_end(5)
            .valign(gtk4::Align::Center)
            .css_classes(["color-swatch"])
            .overflow(gtk4::Overflow::Hidden)
            .visible(false)
            .build();
        container.append(&swatch_box);

        // Takes the title's place and its expansion, so the key hint stays trailing (SCR-01).
        let image = gtk4::Picture::builder()
            .css_classes(["row-thumbnail"])
            // Widget margins sit outside the size request; a CSS margin would come out of it and
            // squeeze the picture, which Contain then centres off the title's edge.
            .margin_top(THUMBNAIL_GAP)
            .margin_bottom(THUMBNAIL_GAP)
            .margin_end(THUMBNAIL_GAP)
            .hexpand(true)
            .halign(gtk4::Align::Start)
            .can_shrink(true)
            .content_fit(gtk4::ContentFit::Contain)
            .visible(false)
            .build();
        container.append(&image);

        // Title
        let title_label = gtk4::Label::builder()
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk4::pango::EllipsizeMode::End)
            .css_classes(["row-title"])
            .build();
        container.append(&title_label);

        // Key hint box
        let hint_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .css_classes(["hint"])
            .build();
        let hint_mod = gtk4::Label::builder()
            .css_classes(["on-surface-dim"])
            .build();
        let hint_key = gtk4::Label::builder().width_request(12).xalign(0.5).build();
        // "Ctrl+B" reads the same in every language: the modifier stays left of its key (RTL smoke).
        hint_box.set_direction(gtk4::TextDirection::Ltr);
        hint_box.append(&hint_mod);
        hint_box.append(&hint_key);
        container.append(&hint_box);

        if let Some(ref cb) = callbacks {
            let click = gtk4::GestureClick::builder().button(1).build();
            let cb_click = cb.on_click.clone();
            let item_weak = list_item.downgrade();
            // On release: a press that becomes a pin drag is no click (TASK-2.3.2-R8).
            click.connect_released(move |gesture, _n, _x, _y| {
                let Some(item_obj) = item_weak.upgrade() else {
                    return;
                };
                let Some(row) = item_obj.item().and_downcast::<RowObject>() else {
                    return;
                };
                let clean_mods = gesture
                    .current_event()
                    .map(|e| e.modifier_state())
                    .unwrap_or_else(gtk4::gdk::ModifierType::empty)
                    & (gtk4::gdk::ModifierType::CONTROL_MASK
                        | gtk4::gdk::ModifierType::ALT_MASK
                        | gtk4::gdk::ModifierType::SHIFT_MASK);
                let ctrl = clean_mods.contains(gtk4::gdk::ModifierType::CONTROL_MASK);
                let alt = clean_mods.contains(gtk4::gdk::ModifierType::ALT_MASK);
                let shift = clean_mods.contains(gtk4::gdk::ModifierType::SHIFT_MASK);
                cb_click(&row, coppy_core::select::Modifiers { ctrl, alt, shift });
            });
            container.add_controller(click);

            // Pins reorder by drag (Maccy `ReorderableContainer`; §5.5 "rewrite on drag").
            let drag = gtk4::DragSource::builder()
                .actions(gtk4::gdk::DragAction::MOVE)
                .build();
            let item_drag = list_item.downgrade();
            drag.connect_prepare(move |source, _x, _y| {
                let row = item_drag
                    .upgrade()
                    .and_then(|item| item.item().and_downcast::<RowObject>())
                    .filter(RowObject::is_pinned)?;
                if let Some(widget) = source.widget() {
                    let icon = gtk4::WidgetPaintable::new(Some(&widget));
                    source.set_icon(Some(&icon), 0, 0);
                }
                Some(gtk4::gdk::ContentProvider::for_value(&row.id().to_value()))
            });
            let cb_begin = cb.on_pin_drag.clone();
            drag.connect_drag_begin(move |_, _| cb_begin(true));
            let cb_end = cb.on_pin_drag.clone();
            drag.connect_drag_end(move |_, _, _| cb_end(false));
            container.add_controller(drag);

            let drop = gtk4::DropTarget::new(i64::static_type(), gtk4::gdk::DragAction::MOVE);
            let cb_drop = cb.on_pin_drop.clone();
            let item_drop = list_item.downgrade();
            drop.connect_drop(move |target, value, _x, y| {
                let Ok(dragged) = value.get::<i64>() else {
                    return false;
                };
                let Some(row) = item_drop
                    .upgrade()
                    .and_then(|item| item.item().and_downcast::<RowObject>())
                    .filter(RowObject::is_pinned)
                else {
                    return false;
                };
                let height = target.widget().map_or(0, |w| w.height());
                cb_drop(dragged, row.id(), y > f64::from(height) / 2.0);
                true
            });
            container.add_controller(drop);

            let motion = gtk4::EventControllerMotion::new();
            let cb_hover = cb.on_hover.clone();
            let item_weak2 = list_item.downgrade();
            let last_pos = std::rc::Rc::new(std::cell::Cell::new((-1.0, -1.0)));
            motion.connect_motion(move |_, x, y| {
                let (lx, ly) = last_pos.get();
                if (x - lx).abs() > 0.5 || (y - ly).abs() > 0.5 {
                    last_pos.set((x, y));
                    if let Some(item_obj) = item_weak2.upgrade() {
                        if let Some(row) = item_obj.item().and_downcast::<RowObject>() {
                            cb_hover(&row);
                        }
                    }
                }
            });
            container.add_controller(motion);
        }

        list_item.set_child(Some(&container));
    });

    let render = Rc::new(move |list_item: &gtk4::ListItem| {
        let Some(item) = list_item.item().and_downcast::<RowObject>() else {
            return;
        };
        let Some(container) = list_item.child().and_downcast::<gtk4::Box>() else {
            return;
        };

        let data = item.imp().data.borrow();

        if data.is_selected {
            container.add_css_class("selected");
        } else {
            container.remove_css_class("selected");
        }

        let mut icon_widget: Option<gtk4::Image> = None;
        let mut title_widget: Option<gtk4::Label> = None;
        let mut hint_widget: Option<gtk4::Box> = None;
        let mut swatch_widget: Option<gtk4::DrawingArea> = None;
        let mut thumb_widget: Option<gtk4::Picture> = None;
        let mut curr = container.first_child();
        while let Some(w) = curr {
            if w.has_css_class("row-title") {
                title_widget = w.downcast_ref::<gtk4::Label>().cloned();
            } else if w.has_css_class("hint") {
                hint_widget = w.downcast_ref::<gtk4::Box>().cloned();
            } else if w.has_css_class("color-swatch") {
                swatch_widget = w.downcast_ref::<gtk4::DrawingArea>().cloned();
            } else if w.has_css_class("row-thumbnail") {
                thumb_widget = w.downcast_ref::<gtk4::Picture>().cloned();
            } else if w.has_css_class("app-icon") {
                icon_widget = w.downcast_ref::<gtk4::Image>().cloned();
            }
            curr = w.next_sibling();
        }

        // App icon: only with show-application-icons, and only for an item with an application
        // (§15 items 15–16; C-025 for the glyph of an app with no .desktop entry).
        let app_name = data.app_id.as_deref().map(app_display_name);
        if let Some(icon) = icon_widget {
            match data.app_id.as_deref() {
                Some(app) if ctx.show_app_icons.get() => {
                    match app_gicon(app) {
                        Some(gicon) => icon.set_from_gicon(&gicon),
                        None => icon.set_icon_name(Some("application-x-executable-symbolic")),
                    }
                    icon.set_visible(true);
                }
                _ => icon.set_visible(false),
            }
        }

        if let Some(lbl) = title_widget.as_ref() {
            lbl.set_text(&data.display_title);
            let colors = ctx.match_colors.get();
            let attrs = build_highlight_attributes(
                &coppy_core::search::byte_ranges(&data.display_title, &data.ranges),
                ctx.highlight_match.get(),
                colors.map(|(bg, _)| bg),
                colors.map(|(_, fg)| fg),
            );
            lbl.set_attributes(Some(&attrs));
        }

        if let Some(swatch) = swatch_widget {
            if let Some(rgba) = data.swatch {
                swatch.set_draw_func(move |_, cr, w, h| {
                    cr.set_source_rgba(
                        rgba.red().into(),
                        rgba.green().into(),
                        rgba.blue().into(),
                        rgba.alpha().into(),
                    );
                    cr.rectangle(0.0, 0.0, f64::from(w), f64::from(h));
                    let _ = cr.fill();
                });
                swatch.set_visible(true);
            } else {
                swatch.set_visible(false);
            }
        }

        // Thumbnail in place of the title for image items (DESIGN-COMPONENTS → Image).
        if let Some(pic) = thumb_widget {
            if data.has_image {
                if let Some(lbl) = title_widget.as_ref() {
                    lbl.set_visible(false);
                }
                let max_h = ctx.image_max_height.get().max(1);
                pic.set_size_request(-1, max_h as i32);
                pic.set_visible(true);
                if let Some(texture) = ctx.cached_thumbnail(data.id) {
                    let (w, h) =
                        thumbnail_size(texture.width() as u32, texture.height() as u32, 340, max_h);
                    pic.set_size_request(w as i32, h as i32);
                    pic.set_paintable(Some(&texture));
                } else {
                    pic.set_paintable(None::<&gtk4::gdk::Paintable>);
                    if let Some(reader) = ctx.reader.borrow().clone() {
                        let id = data.id;
                        let ctx = ctx.clone();
                        let item_weak = list_item.downgrade();
                        let still_bound = {
                            let item_weak = item_weak.clone();
                            move || {
                                item_weak
                                    .upgrade()
                                    .and_then(|li| li.item())
                                    .and_downcast::<RowObject>()
                                    .map(|r| r.id())
                                    == Some(id)
                            }
                        };
                        glib::spawn_future_local(async move {
                            // One thumbnail decode at a time, only for a row still showing it.
                            let Some(_slot) = ctx.decode_slot.acquire().await else {
                                return;
                            };
                            if !still_bound() {
                                return;
                            }
                            let Ok(Some(stored)) = reader.load_item(id, false).await else {
                                return;
                            };
                            let Some(mime) = stored
                                .contents
                                .iter()
                                .find(|c| c.mime_type.starts_with("image/"))
                                .map(|c| c.mime_type.clone())
                            else {
                                return;
                            };
                            let Ok(bytes) = reader.read_content(id, &mime).await else {
                                return;
                            };
                            let Some(Some(texture)) = super::preview::off_thread(move || {
                                decode_thumbnail(bytes, 340, max_h)
                            })
                            .await
                            else {
                                return;
                            };
                            ctx.store_thumbnail(id, texture.clone());
                            // The row may have been recycled for another item meanwhile.
                            let Some(list_item) = item_weak.upgrade() else {
                                return;
                            };
                            if list_item.item().and_downcast::<RowObject>().map(|r| r.id())
                                != Some(id)
                            {
                                return;
                            }
                            let (w, h) = thumbnail_size(
                                texture.width() as u32,
                                texture.height() as u32,
                                340,
                                max_h,
                            );
                            pic.set_size_request(w as i32, h as i32);
                            pic.set_paintable(Some(&texture));
                        });
                    }
                }
            } else {
                pic.set_visible(false);
                pic.set_paintable(None::<&gtk4::gdk::Paintable>);
                if let Some(lbl) = title_widget.as_ref() {
                    lbl.set_visible(true);
                }
            }
        }

        let hint_char = data.pin_char.or(data.key_hint_digit);
        if let Some(hint_box) = hint_widget {
            if let Some((mod_str, key_str)) = format_key_hint(hint_char) {
                hint_box.set_visible(true);
                if let Some(mod_lbl) = hint_box.first_child().and_downcast::<gtk4::Label>() {
                    mod_lbl.set_text(&mod_str);
                }
                if let Some(key_lbl) = hint_box.last_child().and_downcast::<gtk4::Label>() {
                    key_lbl.set_text(&key_str);
                }
            } else {
                hint_box.set_visible(false);
            }
        }

        // §13 item 2: title, application, key and "pinned" for screen readers.
        let label = row_accessible_label(
            &data.display_title,
            app_name.as_deref(),
            hint_char,
            data.pin.is_some(),
        );
        container.update_property(&[gtk4::accessible::Property::Label(&label)]);
    });

    let bound: Rc<RefCell<HashMap<gtk4::ListItem, (RowObject, glib::SignalHandlerId)>>> =
        Rc::default();
    factory.connect_bind({
        let bound = bound.clone();
        move |_, obj| {
            let Some(list_item) = obj.downcast_ref::<gtk4::ListItem>() else {
                return;
            };
            render(list_item);
            let Some(item) = list_item.item().and_downcast::<RowObject>() else {
                return;
            };
            let weak = list_item.downgrade();
            let render = render.clone();
            let handler = item.connect_local("changed", false, move |_| {
                if let Some(list_item) = weak.upgrade() {
                    render(&list_item);
                }
                None
            });
            if let Some((old, old_handler)) = bound
                .borrow_mut()
                .insert(list_item.clone(), (item, handler))
            {
                old.disconnect(old_handler);
            }
        }
    });
    factory.connect_unbind(move |_, obj| {
        let Some(list_item) = obj.downcast_ref::<gtk4::ListItem>() else {
            return;
        };
        let removed = bound.borrow_mut().remove(list_item);
        if let Some((item, handler)) = removed {
            item.disconnect(handler);
        }
    });

    factory
}

#[cfg(test)]
mod tests {

    #![allow(clippy::single_range_in_vec_init)]
    use super::*;

    #[test]
    fn a_new_image_height_drops_the_thumbnails_decoded_at_the_old_one() {
        let ctx = RowContext::default();
        let texture: gtk4::gdk::Texture = gtk4::gdk::MemoryTexture::new(
            1,
            1,
            gtk4::gdk::MemoryFormat::R8g8b8a8,
            &glib::Bytes::from_static(&[0, 0, 0, 255]),
            4,
        )
        .upcast();
        assert!(ctx.set_image_max_height(40));
        ctx.store_thumbnail(1, texture);
        assert!(!ctx.set_image_max_height(40));
        assert!(ctx.cached_thumbnail(1).is_some());
        assert!(ctx.set_image_max_height(70));
        assert!(ctx.cached_thumbnail(1).is_none());
        assert_eq!(ctx.image_max_height.get(), 70);
    }

    #[test]
    fn a_drop_lands_above_or_below_the_target_pin() {
        use super::drop_index;
        // b c d e f: `d` (2) on the upper half of `c` (1) → index 1; on its lower half → no move.
        assert_eq!(drop_index(2, 1, false), Some(1));
        assert_eq!(drop_index(2, 1, true), None);
        // `b` (0) below `e` (3) → index 3; above `e` → index 2.
        assert_eq!(drop_index(0, 3, true), Some(3));
        assert_eq!(drop_index(0, 3, false), Some(2));
        // Above the first and below the last.
        assert_eq!(drop_index(4, 0, false), Some(0));
        assert_eq!(drop_index(0, 4, true), Some(4));
        // Onto itself.
        assert_eq!(drop_index(2, 2, false), None);
        assert_eq!(drop_index(2, 2, true), None);
    }

    #[test]
    fn test_selection_rule() {
        // 0. Empty list -> None
        let sel = decide_initial_selection(true, 0, 0, PinTo::Top);
        assert_eq!(sel, SelectionTarget::None);
        let sel = decide_initial_selection(false, 0, 0, PinTo::Top);
        assert_eq!(sel, SelectionTarget::None);

        // 1. Empty query -> first unpinned
        let sel = decide_initial_selection(true, 2, 5, PinTo::Top);
        assert_eq!(sel, SelectionTarget::History(0));

        let sel = decide_initial_selection(true, 2, 0, PinTo::Top);
        assert_eq!(sel, SelectionTarget::Pin(0));

        // 2. Non-empty with matching pin and pin-to top -> the pin
        let sel = decide_initial_selection(false, 1, 3, PinTo::Top);
        assert_eq!(sel, SelectionTarget::Pin(0));

        // 3. Non-empty with pin-to bottom -> first unpinned match
        let sel = decide_initial_selection(false, 1, 3, PinTo::Bottom);
        assert_eq!(sel, SelectionTarget::History(0));

        // 4. Non-empty with pin-to bottom and no history match -> matching pin
        let sel = decide_initial_selection(false, 1, 0, PinTo::Bottom);
        assert_eq!(sel, SelectionTarget::Pin(0));
    }

    #[test]
    fn test_order_search_rows_keeps_hit_order() {
        let make_summary = |id: i64, title: &str, pin: Option<String>| Summary {
            id,
            title: title.to_string(),
            pin,
            application: None,
            first_copied_at: 100,
            last_copied_at: 100,
            number_of_copies: 1,
            kinds: coppy_core::store::ContentKinds {
                text: true,
                ..Default::default()
            },
            ocr_text: false,
        };

        let row_a = RowObject::new(&make_summary(1, "apple", None), None, false);
        let row_b = RowObject::new(&make_summary(2, "banana", None), None, false);
        let row_c = RowObject::new(&make_summary(3, "cherry", None), None, false);
        let row_pin = RowObject::new(
            &make_summary(4, "pinned_item", Some("p".to_string())),
            Some('p'),
            false,
        );

        let all_rows = vec![row_a, row_b, row_c, row_pin];

        // Hits arrived in order: cherry (3), apple (1), pinned (4), banana (2)
        let hits = vec![
            SearchHit {
                id: 3,
                ranges: vec![0..1],
            },
            SearchHit {
                id: 1,
                ranges: vec![0..1],
            },
            SearchHit {
                id: 4,
                ranges: vec![0..1],
            },
            SearchHit {
                id: 2,
                ranges: vec![0..1],
            },
        ];

        let (pins, history) = order_search_rows(&all_rows, &hits);

        assert_eq!(pins.len(), 1);
        assert_eq!(pins[0].id(), 4);

        assert_eq!(history.len(), 3);
        assert_eq!(history[0].id(), 3);
        assert_eq!(history[1].id(), 1);
        assert_eq!(history[2].id(), 2);
    }

    #[test]
    fn test_assign_key_hints() {
        let make_row = |id: i64, pin: Option<String>| {
            let summary = Summary {
                id,
                title: format!("item {id}"),
                pin,
                application: None,
                first_copied_at: 100,
                last_copied_at: 100,
                number_of_copies: 1,
                kinds: coppy_core::store::ContentKinds {
                    text: true,
                    ..Default::default()
                },
                ocr_text: false,
            };
            RowObject::new(&summary, None, false)
        };

        // 12 history rows, row 1 has empty string pin "", row 2 has None
        let mut rows = Vec::new();
        for i in 1..=12 {
            let pin = if i == 1 { Some("".to_string()) } else { None };
            rows.push(make_row(i, pin));
        }

        assign_key_hints(&rows);

        // Row 1 has pin "": pinned with no key (§5.5), so it takes no digit and is not counted.
        assert!(rows[0].is_pinned());
        assert_eq!(rows[0].key_hint_digit(), None);
        assert_eq!(rows[1].key_hint_digit(), Some('1'));
        assert_eq!(rows[9].key_hint_digit(), Some('9'));
        // The tenth unpinned row and beyond receive None
        assert_eq!(rows[10].key_hint_digit(), None);
        assert_eq!(rows[11].key_hint_digit(), None);
    }

    #[test]
    fn row_state_changes_announce_a_redraw_once_per_change() {
        let summary = Summary {
            id: 1,
            title: "topic".to_string(),
            pin: None,
            application: None,
            first_copied_at: 100,
            last_copied_at: 100,
            number_of_copies: 1,
            kinds: coppy_core::store::ContentKinds {
                text: true,
                ..Default::default()
            },
            ocr_text: false,
        };
        let row = RowObject::new(&summary, None, false);
        let count = Rc::new(Cell::new(0));
        let seen = count.clone();
        row.connect_local("changed", false, move |_| {
            seen.set(seen.get() + 1);
            None
        });

        row.set_selected(true);
        row.set_selected(true);
        row.set_ranges(vec![0..2]);
        row.set_ranges(vec![0..2]);
        row.set_ranges(Vec::new());
        row.set_key_hint_digit(Some('2'));
        row.set_key_hint_digit(Some('2'));
        row.set_selected(false);

        assert_eq!(count.get(), 5);
    }
}
