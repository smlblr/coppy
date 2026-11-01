//! The header row's narrow rule: title, search field, preview toggle (SCR-01, C-034).

mod imp {
    use gtk4::prelude::*;
    use gtk4::subclass::prelude::*;
    use gtk4::{glib, gsk};

    /// The header's `spacing.sm` between its parts (SCR-01 → Header row).
    const SPACING: i32 = 5;

    /// The search field and the toggle fit; the title is laid out only while the field beside it
    /// still shows its whole placeholder (SCR-01 → Longest content, C-034), and the toggle yields
    /// too when only its room lets the placeholder show whole (C-057, tr-TR at the 200 px floor).
    #[derive(Default)]
    pub struct HeaderLayout;

    #[glib::object_subclass]
    impl ObjectSubclass for HeaderLayout {
        const NAME: &'static str = "CoppyHeaderLayout";
        type Type = super::HeaderLayout;
        type ParentType = gtk4::LayoutManager;
    }

    impl ObjectImpl for HeaderLayout {}

    /// Title, field and toggle in child order, each `None` when hidden by a setting.
    fn parts(widget: &gtk4::Widget) -> [Option<gtk4::Widget>; 3] {
        let title = widget.first_child();
        let field = title.as_ref().and_then(|w| w.next_sibling());
        let toggle = field.as_ref().and_then(|w| w.next_sibling());
        // `is_visible` is false for every part of a window not yet shown: the first opening
        // measured an empty header (TASK-2.3.2-R10).
        [title, field, toggle].map(|w| w.filter(|w| w.get_visible()))
    }

    fn width(widget: &Option<gtk4::Widget>) -> (i32, i32) {
        widget.as_ref().map_or((0, 0), |w| {
            let (min, nat, ..) = w.measure(gtk4::Orientation::Horizontal, -1);
            (min, nat)
        })
    }

    /// The text widget inside the search entry.
    fn text_of(field: &gtk4::Widget) -> Option<gtk4::Widget> {
        let mut stack = vec![field.clone()];
        while let Some(widget) = stack.pop() {
            if widget.downcast_ref::<gtk4::Text>().is_some() {
                return Some(widget);
            }
            let mut child = widget.first_child();
            while let Some(next) = child {
                child = next.next_sibling();
                stack.push(next);
            }
        }
        None
    }

    /// The entry's chrome (icon and padding) plus its placeholder's width: the room that shows the
    /// placeholder whole. The entry's own minimum also holds a few characters of text.
    fn field_room(field: &gtk4::Widget, field_min: i32) -> i32 {
        let placeholder = field
            .downcast_ref::<gtk4::SearchEntry>()
            .and_then(|entry| entry.placeholder_text())
            .unwrap_or_default();
        let text_min =
            text_of(field).map_or(0, |text| text.measure(gtk4::Orientation::Horizontal, -1).0);
        field_min - text_min + field.create_pango_layout(Some(&placeholder)).pixel_size().0
    }

    fn gaps(present: usize) -> i32 {
        SPACING * present.saturating_sub(1) as i32
    }

    impl LayoutManagerImpl for HeaderLayout {
        fn measure(
            &self,
            widget: &gtk4::Widget,
            orientation: gtk4::Orientation,
            for_size: i32,
        ) -> (i32, i32, i32, i32) {
            let [title, field, toggle] = parts(widget);
            if orientation == gtk4::Orientation::Vertical {
                let (min, nat) = [&title, &field, &toggle]
                    .into_iter()
                    .flatten()
                    .map(|w| w.measure(orientation, for_size))
                    .fold((0, 0), |(a, b), (min, nat, ..)| (a.max(min), b.max(nat)));
                return (min, nat, -1, -1);
            }
            let ((_, title_nat), (field_min, field_nat), (_, toggle_nat)) =
                (width(&title), width(&field), width(&toggle));
            let core = [&field, &toggle].into_iter().flatten().count();
            let all = core + usize::from(title.is_some());
            (
                field_min + toggle_nat + gaps(core),
                title_nat + field_nat + toggle_nat + gaps(all),
                -1,
                -1,
            )
        }

        fn allocate(&self, widget: &gtk4::Widget, width_px: i32, height: i32, _baseline: i32) {
            let [title, field, toggle] = parts(widget);
            let ((_, title_nat), (field_min, _), (_, toggle_nat)) =
                (width(&title), width(&field), width(&toggle));
            let core = [&field, &toggle].into_iter().flatten().count();
            let field_needs = field.as_ref().map_or(0, |f| field_room(f, field_min));
            let show_title = title.is_some()
                && width_px >= title_nat + field_needs + toggle_nat + gaps(core + 1);
            let show_toggle = toggle.is_some() && width_px >= field_needs + toggle_nat + gaps(core)
                || width_px < field_needs;
            if let Some(t) = &title {
                t.set_child_visible(show_title);
            }
            if let Some(t) = &toggle {
                t.set_child_visible(show_toggle);
            }
            let mut x = 0;
            let mut place = |w: &gtk4::Widget, w_px: i32| {
                let at = gtk4::graphene::Point::new(x as f32, 0.0);
                w.allocate(w_px, height, -1, Some(gsk::Transform::new().translate(&at)));
                x += w_px + SPACING;
            };
            if show_title {
                if let Some(t) = &title {
                    place(t, title_nat);
                }
            }
            let used = if show_title { title_nat + SPACING } else { 0 };
            let toggle_room = toggle
                .as_ref()
                .filter(|_| show_toggle)
                .map_or(0, |_| toggle_nat + SPACING);
            if let Some(f) = &field {
                place(f, (width_px - used - toggle_room).max(field_min));
            }
            if let Some(t) = toggle.as_ref().filter(|_| show_toggle) {
                place(t, toggle_nat);
            }
        }
    }
}

gtk4::glib::wrapper! {
    pub struct HeaderLayout(ObjectSubclass<imp::HeaderLayout>) @extends gtk4::LayoutManager;
}

impl Default for HeaderLayout {
    fn default() -> Self {
        gtk4::glib::Object::new()
    }
}
