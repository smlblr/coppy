//! Row objects, shared factory, selection model and list views (TASK-2.3.2; SCR-01).

use std::cell::RefCell;
use std::ops::Range;

use glib::subclass::prelude::*;
use gtk4::gdk::RGBA;
use gtk4::glib;
use gtk4::prelude::*;
use linuxxy_core::order::PinTo;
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
    if is_empty_query {
        if history_count > 0 {
            SelectionTarget::History(0)
        } else if pin_count > 0 {
            SelectionTarget::Pin(0)
        } else {
            SelectionTarget::Footer(0)
        }
    } else {
        match pin_to {
            PinTo::Top => {
                if pin_count > 0 {
                    SelectionTarget::Pin(0)
                } else if history_count > 0 {
                    SelectionTarget::History(0)
                } else {
                    SelectionTarget::Footer(0)
                }
            }
            PinTo::Bottom => {
                if history_count > 0 {
                    SelectionTarget::History(0)
                } else if pin_count > 0 {
                    SelectionTarget::Pin(0)
                } else {
                    SelectionTarget::Footer(0)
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
        self.imp().data.borrow().pin.is_some()
    }

    pub fn set_selected(&self, selected: bool) {
        self.imp().data.borrow_mut().is_selected = selected;
    }

    pub fn is_selected(&self) -> bool {
        self.imp().data.borrow().is_selected
    }

    pub fn set_key_hint_digit(&self, digit: Option<char>) {
        self.imp().data.borrow_mut().key_hint_digit = digit;
    }

    pub fn set_ranges(&self, ranges: Vec<Range<usize>>) {
        self.imp().data.borrow_mut().ranges = ranges;
    }
}

/// Creates a shared `GtkSignalListItemFactory` for both pins and history rows.
pub fn create_row_factory(
    highlight_match: HighlightMatch,
    match_color: Option<RGBA>,
    on_match_color: Option<RGBA>,
    show_app_icons: bool,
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
    use super::*;

    #[test]
    fn test_selection_rule() {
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
}
