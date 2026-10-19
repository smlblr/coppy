//! Row objects, shared factory, selection model and list views (TASK-2.3.2; SCR-01).

use std::cell::RefCell;
use std::ops::Range;

use glib::subclass::prelude::*;
use gtk4::gdk::RGBA;
use gtk4::glib;
use gtk4::prelude::*;
use linuxxy_core::order::PinTo;
use linuxxy_core::search::SearchHit;
use linuxxy_core::store::Summary;

use super::row::{build_highlight_attributes, cut_display_title, format_key_hint, parse_hex_color};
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
        const NAME: &'static str = "LinuxxyRowObject";
        type Type = super::RowObject;
    }

    impl ObjectImpl for RowObject {}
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
            app_id: None,
        };
        *obj.imp().data.borrow_mut() = data;
        obj
    }

    pub fn id(&self) -> i64 {
        self.imp().data.borrow().id
    }

    pub fn is_pinned(&self) -> bool {
        self.imp()
            .data
            .borrow()
            .pin
            .as_deref()
            .is_some_and(|p| !p.is_empty())
    }

    pub fn pin(&self) -> Option<String> {
        self.imp().data.borrow().pin.clone()
    }

    pub fn set_selected(&self, selected: bool) {
        self.imp().data.borrow_mut().is_selected = selected;
    }

    pub fn is_selected(&self) -> bool {
        self.imp().data.borrow().is_selected
    }

    pub fn pin_char(&self) -> Option<char> {
        self.imp().data.borrow().pin_char
    }

    pub fn set_key_hint_digit(&self, digit: Option<char>) {
        self.imp().data.borrow_mut().key_hint_digit = digit;
    }

    pub fn key_hint_digit(&self) -> Option<char> {
        self.imp().data.borrow().key_hint_digit
    }

    pub fn set_ranges(&self, ranges: Vec<Range<usize>>) {
        self.imp().data.borrow_mut().ranges = ranges;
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
    for (i, row) in history_rows.iter().enumerate() {
        if i < 9 && !row.is_pinned() {
            let digit = char::from_digit((i + 1) as u32, 10);
            row.set_key_hint_digit(digit);
        } else {
            row.set_key_hint_digit(None);
        }
    }
}

pub type RowClickCallback = std::rc::Rc<dyn Fn(&RowObject, linuxxy_core::select::Modifiers)>;
pub type RowHoverCallback = std::rc::Rc<dyn Fn(&RowObject)>;

#[derive(Clone)]
pub struct RowCallbacks {
    pub on_click: RowClickCallback,
    pub on_hover: RowHoverCallback,
}

/// Creates a shared `GtkSignalListItemFactory` for both pins and history rows.
pub fn create_row_factory(
    highlight_match: HighlightMatch,
    match_color: Option<RGBA>,
    on_match_color: Option<RGBA>,
    show_app_icons: bool,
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
            .height_request(24)
            .build();

        // Optional app icon (15x15)
        let icon = gtk4::Image::builder()
            .pixel_size(15)
            .css_classes(["app-icon"])
            .visible(show_app_icons)
            .build();
        container.append(&icon);

        // Optional swatch or thumbnail
        let swatch_box = gtk4::Box::builder()
            .width_request(12)
            .height_request(12)
            .css_classes(["color-swatch"])
            .visible(false)
            .build();
        container.append(&swatch_box);

        let image = gtk4::Image::builder()
            .css_classes(["row-thumbnail"])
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
        hint_box.append(&hint_mod);
        hint_box.append(&hint_key);
        container.append(&hint_box);

        if let Some(ref cb) = callbacks {
            let click = gtk4::GestureClick::builder().button(1).build();
            let cb_click = cb.on_click.clone();
            let item_weak = list_item.downgrade();
            click.connect_pressed(move |gesture, _n, _x, _y| {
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
                cb_click(&row, linuxxy_core::select::Modifiers { ctrl, alt, shift });
            });
            container.add_controller(click);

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

    factory.connect_bind(move |_, obj| {
        let Some(list_item) = obj.downcast_ref::<gtk4::ListItem>() else {
            return;
        };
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

        // Title and highlights
        if let Some(child) = container.first_child() {
            // Traverse children: icon, swatch, image, title, hint
            let mut curr = Some(child);
            let mut title_widget: Option<gtk4::Label> = None;
            let mut hint_widget: Option<gtk4::Box> = None;
            let mut swatch_widget: Option<gtk4::Box> = None;

            while let Some(w) = curr {
                if w.has_css_class("row-title") {
                    title_widget = w.downcast_ref::<gtk4::Label>().cloned();
                } else if w.has_css_class("hint") {
                    hint_widget = w.downcast_ref::<gtk4::Box>().cloned();
                } else if w.has_css_class("color-swatch") {
                    swatch_widget = w.downcast_ref::<gtk4::Box>().cloned();
                }
                curr = w.next_sibling();
            }

            if let Some(lbl) = title_widget {
                lbl.set_text(&data.display_title);
                let attrs = build_highlight_attributes(
                    &data.ranges,
                    highlight_match,
                    match_color,
                    on_match_color,
                );
                lbl.set_attributes(Some(&attrs));
            }

            if let Some(swatch) = swatch_widget {
                if let Some(rgba) = data.swatch {
                    swatch.set_visible(true);
                    // Set custom background color for swatch
                    let hex = format!(
                        "#{:02x}{:02x}{:02x}",
                        (rgba.red() * 255.0) as u8,
                        (rgba.green() * 255.0) as u8,
                        (rgba.blue() * 255.0) as u8
                    );
                    // Using snapshot / inline style safely
                    swatch.set_tooltip_text(Some(&hex));
                } else {
                    swatch.set_visible(false);
                }
            }

            if let Some(hint_box) = hint_widget {
                let hint_char = data.pin_char.or(data.key_hint_digit);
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
        }
    });

    factory
}

#[cfg(test)]
mod tests {
    #![allow(clippy::single_range_in_vec_init)]
    use super::*;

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
            kinds: linuxxy_core::store::ContentKinds {
                text: true,
                ..Default::default()
            },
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
                kinds: linuxxy_core::store::ContentKinds {
                    text: true,
                    ..Default::default()
                },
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

        // Row 1 (i=0) has pin "" -> unpinned, so it receives hint '1'
        assert_eq!(rows[0].key_hint_digit(), Some('1'));
        assert_eq!(rows[1].key_hint_digit(), Some('2'));
        assert_eq!(rows[8].key_hint_digit(), Some('9'));
        // Row 10 (i=9) and beyond receive None
        assert_eq!(rows[9].key_hint_digit(), None);
        assert_eq!(rows[10].key_hint_digit(), None);
    }
}
