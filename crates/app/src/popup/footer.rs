//! Footer rows, actions, shortcuts, and narrow rule (TASK-2.3.2; SCR-01).

use gettextrs::gettext;
use gtk4::gdk;
use gtk4::prelude::*;

/// Number of items in the footer.
pub const FOOTER_ITEM_COUNT: usize = 4;

/// Identifies an item in the footer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FooterItemId {
    Clear,
    Preferences,
    About,
    Quit,
}

/// Narrow rule calculation: drops key hint before the label truncates (SCR-01, DESIGN-LAYOUT).
pub fn should_show_hint(available_width: i32, label_width: i32, hint_width: i32, gap: i32) -> bool {
    available_width >= label_width + gap + hint_width
}

/// `spacing.xl` between a row's label and its key hint (DESIGN-LAYOUT → Row).
const HINT_GAP: i32 = 12;

mod row_layout {
    use super::{HINT_GAP, should_show_hint};
    use gtk4::prelude::*;
    use gtk4::subclass::prelude::*;
    use gtk4::{glib, gsk};

    /// A footer row's label never truncates: its width is the row's minimum, and the key hint
    /// is laid out only while both fit (SCR-01 edge cases, DESIGN-LAYOUT → Narrow and long).
    #[derive(Default)]
    pub struct FooterRowLayout;

    #[glib::object_subclass]
    impl ObjectSubclass for FooterRowLayout {
        const NAME: &'static str = "LinuxxyFooterRowLayout";
        type Type = super::FooterRowLayout;
        type ParentType = gtk4::LayoutManager;
    }

    impl ObjectImpl for FooterRowLayout {}

    fn parts(widget: &gtk4::Widget) -> Option<(gtk4::Widget, gtk4::Widget)> {
        let label = widget.first_child()?;
        let hint = label.next_sibling()?;
        Some((label, hint))
    }

    impl LayoutManagerImpl for FooterRowLayout {
        fn measure(
            &self,
            widget: &gtk4::Widget,
            orientation: gtk4::Orientation,
            for_size: i32,
        ) -> (i32, i32, i32, i32) {
            let Some((label, hint)) = parts(widget) else {
                return (0, 0, -1, -1);
            };
            let (_, label_nat, ..) = label.measure(orientation, -1);
            let (hint_min, hint_nat, ..) = if hint.is_visible() {
                hint.measure(orientation, -1)
            } else {
                (0, 0, -1, -1)
            };
            if orientation == gtk4::Orientation::Horizontal {
                let natural = if hint_nat > 0 {
                    label_nat + HINT_GAP + hint_nat
                } else {
                    label_nat
                };
                (label_nat, natural, -1, -1)
            } else {
                let (label_min, ..) = label.measure(orientation, for_size);
                (label_min.max(hint_min), label_nat.max(hint_nat), -1, -1)
            }
        }

        fn allocate(&self, widget: &gtk4::Widget, width: i32, height: i32, _baseline: i32) {
            let Some((label, hint)) = parts(widget) else {
                return;
            };
            let (_, label_nat, ..) = label.measure(gtk4::Orientation::Horizontal, -1);
            let (_, hint_nat, ..) = hint.measure(gtk4::Orientation::Horizontal, -1);
            let show = hint.is_visible()
                && hint_nat > 0
                && should_show_hint(width, label_nat, hint_nat, HINT_GAP);
            hint.set_child_visible(show);
            if show {
                label.allocate(width - HINT_GAP - hint_nat, height, -1, None);
                let at = gtk4::graphene::Point::new((width - hint_nat) as f32, 0.0);
                hint.allocate(
                    hint_nat,
                    height,
                    -1,
                    Some(gsk::Transform::new().translate(&at)),
                );
            } else {
                label.allocate(width, height, -1, None);
            }
        }
    }
}

gtk4::glib::wrapper! {
    pub struct FooterRowLayout(ObjectSubclass<row_layout::FooterRowLayout>)
        @extends gtk4::LayoutManager;
}

impl Default for FooterRowLayout {
    fn default() -> Self {
        gtk4::glib::Object::new()
    }
}

/// The modifier text and the key text of an accelerator, the modifiers in SCR-01's order
/// (Ctrl, Alt, Shift) and each localized by GTK ("Strg+" in de-DE).
pub(crate) fn accel_parts(key: gdk::Key, mods: gdk::ModifierType) -> (String, String) {
    let gtk_key_label = gtk4::accelerator_get_label(key, gdk::ModifierType::empty()).to_string();
    let mut mod_label = String::new();
    for modifier in [
        gdk::ModifierType::CONTROL_MASK,
        gdk::ModifierType::ALT_MASK,
        gdk::ModifierType::SHIFT_MASK,
    ] {
        if mods.contains(modifier) {
            let full = gtk4::accelerator_get_label(key, modifier);
            mod_label.push_str(
                full.strip_suffix(gtk_key_label.as_str())
                    .unwrap_or_default(),
            );
        }
    }
    // GTK spells the keysym "BackSpace"; SCR-01 writes the hint as copy (TASK-2.3.2-R4).
    let key_label = if key == gdk::Key::BackSpace {
        gettext("Backspace")
    } else {
        gtk_key_label
    };
    (mod_label, key_label)
}

/// Represents one row in the footer.
pub struct FooterItemWidget {
    pub container: gtk4::Box,
    pub label: gtk4::Label,
    pub hint_box: gtk4::Box,
    pub hint_mod: gtk4::Label,
    pub hint_key: gtk4::Label,
    pub id: FooterItemId,
}

impl FooterItemWidget {
    pub fn new(id: FooterItemId) -> Self {
        let container = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .css_classes(["footer-item", "row-item"])
            .height_request(24)
            .build();

        let label = gtk4::Label::builder().xalign(0.0).hexpand(true).build();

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

        container.append(&label);
        container.append(&hint_box);
        container.set_layout_manager(Some(FooterRowLayout::default()));

        let mut item = Self {
            container,
            label,
            hint_box,
            hint_mod,
            hint_key,
            id,
        };
        item.update_text(false);
        item
    }

    /// Updates label text and hint depending on whether Shift is held (for Clear/Clear all).
    pub fn update_text(&mut self, shift_held: bool) {
        let ctrl = gdk::ModifierType::CONTROL_MASK;
        let ctrl_alt = ctrl | gdk::ModifierType::ALT_MASK;
        let (label, hint) = match self.id {
            FooterItemId::Clear if shift_held => (
                gettext("Clear all"),
                Some((
                    gdk::Key::BackSpace,
                    ctrl_alt | gdk::ModifierType::SHIFT_MASK,
                )),
            ),
            FooterItemId::Clear => (gettext("Clear"), Some((gdk::Key::BackSpace, ctrl_alt))),
            FooterItemId::Preferences => (gettext("Preferences…"), Some((gdk::Key::comma, ctrl))),
            FooterItemId::About => (gettext("About"), None),
            FooterItemId::Quit => (gettext("Quit"), Some((gdk::Key::q, ctrl))),
        };
        self.label.set_text(&label);
        match hint {
            Some((key, mods)) => {
                let (mod_label, key_label) = accel_parts(key, mods);
                self.hint_mod.set_text(&mod_label);
                self.hint_key.set_text(&key_label);
                self.hint_box.set_visible(true);
            }
            None => self.hint_box.set_visible(false),
        }
    }

    pub fn set_selected(&self, selected: bool) {
        if selected {
            self.container.add_css_class("selected");
        } else {
            self.container.remove_css_class("selected");
        }
    }

    pub fn set_disabled(&self, disabled: bool) {
        if disabled {
            self.container.add_css_class("disabled");
            self.container.set_sensitive(false);
        } else {
            self.container.remove_css_class("disabled");
            self.container.set_sensitive(true);
        }
    }
}

/// The footer container holding the 4 rows (SCR-01).
pub struct FooterWidget {
    pub container: gtk4::Box,
    pub items: Vec<FooterItemWidget>,
}

impl FooterWidget {
    pub fn new() -> Self {
        let container = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .css_classes(["footer"])
            .build();

        let mut items = Vec::with_capacity(FOOTER_ITEM_COUNT);
        for id in [
            FooterItemId::Clear,
            FooterItemId::Preferences,
            FooterItemId::About,
            FooterItemId::Quit,
        ] {
            let item = FooterItemWidget::new(id);
            if matches!(id, FooterItemId::Preferences | FooterItemId::About) {
                // In M2 Preferences and About are disabled (SCR-OVERVIEW -> Disabled; SCR-06, SCR-11 in M3)
                item.set_disabled(true);
            }
            container.append(&item.container);
            items.push(item);
        }

        Self { container, items }
    }

    pub fn setup_events(
        &self,
        on_click: std::rc::Rc<dyn Fn(FooterItemId, linuxxy_core::select::Modifiers)>,
        on_hover: std::rc::Rc<dyn Fn(usize)>,
    ) {
        for (idx, item) in self.items.iter().enumerate() {
            let id = item.id;
            let click = gtk4::GestureClick::builder().button(1).build();
            let on_c = on_click.clone();
            click.connect_pressed(move |gesture, _n_press, _x, _y| {
                let clean_mods = gesture
                    .current_event()
                    .map(|e| e.modifier_state())
                    .unwrap_or_else(gdk::ModifierType::empty)
                    & (gdk::ModifierType::CONTROL_MASK
                        | gdk::ModifierType::ALT_MASK
                        | gdk::ModifierType::SHIFT_MASK);
                let ctrl = clean_mods.contains(gdk::ModifierType::CONTROL_MASK);
                let alt = clean_mods.contains(gdk::ModifierType::ALT_MASK);
                let shift = clean_mods.contains(gdk::ModifierType::SHIFT_MASK);
                on_c(id, linuxxy_core::select::Modifiers { ctrl, alt, shift });
            });
            item.container.add_controller(click);

            let motion = gtk4::EventControllerMotion::new();
            let on_h = on_hover.clone();
            let last_pos = std::rc::Rc::new(std::cell::Cell::new((-1.0, -1.0)));
            motion.connect_motion(move |_, x, y| {
                let (lx, ly) = last_pos.get();
                if (x - lx).abs() > 0.5 || (y - ly).abs() > 0.5 {
                    last_pos.set((x, y));
                    on_h(idx);
                }
            });
            item.container.add_controller(motion);
        }
    }

    #[allow(dead_code)]
    pub fn update_shift_state(&mut self, shift_held: bool) {
        if let Some(item) = self.items.get_mut(0) {
            item.update_text(shift_held);
        }
    }

    /// The nearest enabled row after (or before) `from`; disabled rows are non-interactive
    /// (SCR-OVERVIEW → Disabled, TASK-2.3.3-R4).
    pub fn next_selectable(&self, from: usize, forward: bool) -> Option<usize> {
        let enabled = |i: &usize| self.items[*i].container.is_sensitive();
        if forward {
            (from + 1..self.items.len()).find(enabled)
        } else {
            (0..from).rev().find(enabled)
        }
    }

    pub fn is_selectable(&self, index: usize) -> bool {
        self.items
            .get(index)
            .is_some_and(|i| i.container.is_sensitive())
    }

    pub fn set_selected_index(&self, index: Option<usize>) {
        for (i, item) in self.items.iter().enumerate() {
            item.set_selected(index == Some(i));
        }
    }
}

impl Default for FooterWidget {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_footer_narrow_rule() {
        let label_w = 60;
        let hint_w = 40;
        let gap = 12;

        // Fits
        assert!(should_show_hint(120, label_w, hint_w, gap));
        assert!(should_show_hint(112, label_w, hint_w, gap));

        // Does not fit: hint dropped first
        assert!(!should_show_hint(111, label_w, hint_w, gap));
        assert!(!should_show_hint(80, label_w, hint_w, gap));
        assert!(!should_show_hint(50, label_w, hint_w, gap));
    }
}
