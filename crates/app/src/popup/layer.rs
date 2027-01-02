//! The popup as a layer surface (KDE, ADR-024): gtk4-layer-shell's side of `KdePopup`, and the edge drag
//! that resizes it (C-104).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use coppy_desktop::kde::popup::{Spot, Surface};
use coppy_desktop::placement::{Edges, Rect};
use coppy_desktop::popup::Grab;
use gtk4::gdk;
use gtk4::glib;
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use libadwaita as adw;
use tracing::warn;

use super::steady::SteadyDrag;
use super::{LIST_MARGIN, MIN_POPUP_WIDTH, POPUP_TITLE, PopupController};

/// Ignores every panel's reserved area: margins count from the output's edges (C-102).
const WHOLE_OUTPUT: i32 = -1;
/// Moved by the panels: KWin centres an unanchored surface in the area they leave.
const FREE_AREA: i32 = 0;
/// A corner drags both of its edges this far along either.
const CORNER: f64 = 16.0;

pub struct LayerSurface {
    window: adw::ApplicationWindow,
    list_column: gtk4::Box,
}

impl LayerSurface {
    /// Turns the popup into a layer surface; GTK must not have realized it yet.
    pub fn new(popup: &PopupController) -> Self {
        let window = popup.window();
        if window.is_realized() {
            // Opened before the desktop was known: the next opening is a layer surface.
            window.set_visible(false);
            WidgetExt::unrealize(&window);
        }
        window.init_layer_shell();
        window.set_namespace(Some(POPUP_TITLE));
        window.set_layer(Layer::Top);
        window.set_keyboard_mode(KeyboardMode::None);
        super::shadow::follow(&window);
        window.connect_map(ask_for_keyboard_after_first_frame);
        window.connect_unmap(|window| window.set_keyboard_mode(KeyboardMode::None));
        Self {
            window,
            list_column: popup.0.borrow().list_column_box.clone(),
        }
    }

    fn monitor_named(&self, name: &str) -> Option<gdk::Monitor> {
        let monitors = WidgetExt::display(&self.window).monitors();
        (0..monitors.n_items())
            .filter_map(|index| monitors.item(index).and_downcast::<gdk::Monitor>())
            .find(|monitor| monitor.connector().as_deref() == Some(name))
    }
}

impl Surface for LayerSurface {
    fn is_shown(&self) -> bool {
        self.window.is_visible()
    }

    fn size(&self) -> (i32, i32) {
        match self.window.surface() {
            Some(surface) if self.window.is_mapped() => (surface.width(), surface.height()),
            _ => self.window.default_size(),
        }
    }

    fn min_size(&self) -> (i32, i32) {
        let content = |orientation| {
            self.window
                .child()
                .map_or(0, |child| child.measure(orientation, -1).0)
        };
        // The column asks for the width it has, so its own floor is the one that counts.
        (
            MIN_POPUP_WIDTH + 2 * LIST_MARGIN,
            content(gtk4::Orientation::Vertical),
        )
    }

    fn output(&self) -> Option<(String, Rect)> {
        let surface = self.window.surface()?;
        let monitor = WidgetExt::display(&self.window).monitor_at_surface(&surface)?;
        let g = monitor.geometry();
        Some((
            monitor.connector()?.to_string(),
            Rect::new(g.x(), g.y(), g.width(), g.height()),
        ))
    }

    fn has_output(&self, name: &str, geometry: Rect) -> bool {
        self.monitor_named(name).is_some_and(|monitor| {
            let g = monitor.geometry();
            Rect::new(g.x(), g.y(), g.width(), g.height()) == geometry
        })
    }

    fn set_spot(&self, spot: Option<&Spot>) {
        let window = &self.window;
        let Some(spot) = spot else {
            for edge in [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom] {
                window.set_anchor(edge, false);
                window.set_margin(edge, 0);
            }
            window.set_exclusive_zone(FREE_AREA);
            if window.monitor().is_some() {
                window.set_monitor(None);
            }
            return;
        };
        window.set_exclusive_zone(WHOLE_OUTPUT);
        // Setting a monitor maps the surface again, so only a change is set.
        if window.monitor().and_then(|m| m.connector()).as_deref() != Some(&*spot.output) {
            let monitor = self.monitor_named(&spot.output);
            if monitor.is_none() {
                warn!("no monitor is named as KWin's output; the compositor chooses one");
            }
            window.set_monitor(monitor.as_ref());
        }
        let (output, frame) = (spot.output_geometry, spot.frame);
        for (edge, held, margin) in [
            (Edge::Left, !spot.hold_right, frame.x - output.x),
            (Edge::Right, spot.hold_right, output.right() - frame.right()),
            (Edge::Top, !spot.hold_bottom, frame.y - output.y),
            (
                Edge::Bottom,
                spot.hold_bottom,
                output.bottom() - frame.bottom(),
            ),
        ] {
            window.set_anchor(edge, held);
            window.set_margin(edge, if held { margin } else { 0 });
        }
    }

    fn resize(&self, (width, height): (i32, i32)) {
        self.window.set_default_size(width, height);
    }

    fn set_list_width(&self, width: i32) {
        self.list_column.set_width_request(width - 2 * LIST_MARGIN);
    }
}

/// KWin focuses a surface that starts to want the keyboard once it is on screen, with no focus-stealing
/// check. Wanted in the same commit as the first frame, the check applies (KWin 6.6, level Medium).
fn ask_for_keyboard_after_first_frame(window: &adw::ApplicationWindow) {
    let Some(clock) = window.frame_clock() else {
        window.set_keyboard_mode(KeyboardMode::OnDemand);
        return;
    };
    let handler: Rc<RefCell<Option<glib::SignalHandlerId>>> = Rc::default();
    let (weak, own) = (window.downgrade(), handler.clone());
    let id = clock.connect_after_paint(move |clock| {
        if let Some(id) = own.take() {
            clock.disconnect(id);
        }
        if let Some(window) = weak.upgrade().filter(|window| window.is_mapped()) {
            window.set_keyboard_mode(KeyboardMode::OnDemand);
        }
    });
    handler.replace(Some(id));
}

/// The edges a press at (`x`, `y`) takes hold of: the margin around the content, longer at corners.
fn edges_at(x: f64, y: f64, width: f64, height: f64) -> Edges {
    let zone = f64::from(LIST_MARGIN);
    let (left, right) = (x < zone, x >= width - zone);
    let (top, bottom) = (y < zone, y >= height - zone);
    let (side, end) = (left || right, top || bottom);
    Edges {
        left: left || (end && x < CORNER),
        right: right || (end && x >= width - CORNER),
        top: top || (side && y < CORNER),
        bottom: bottom || (side && y >= height - CORNER),
    }
}

fn cursor_name(edges: Edges) -> Option<&'static str> {
    Some(match (edges.left, edges.right, edges.top, edges.bottom) {
        (true, _, true, _) => "nw-resize",
        (true, _, _, true) => "sw-resize",
        (_, true, true, _) => "ne-resize",
        (_, true, _, true) => "se-resize",
        (true, ..) => "w-resize",
        (_, true, ..) => "e-resize",
        (_, _, true, _) => "n-resize",
        (_, _, _, true) => "s-resize",
        _ => return None,
    })
}

/// KWin gives a layer surface no resize edges; these are the app's.
pub fn resize_by_edges(popup: &PopupController) {
    let window = popup.window();
    let edges = {
        let popup = popup.clone();
        Rc::new(move |x: f64, y: f64| {
            let s = popup.0.borrow();
            let (width, height) = (s.window.width(), s.window.height());
            let mut edges = edges_at(x, y, f64::from(width), f64::from(height));
            // Beside an open pane the list keeps its width; the pane has its own divider.
            if s.preview_open.get() || s.preview_wide.get() {
                edges.left = false;
                edges.right = false;
            }
            edges
        })
    };

    let drag = gtk4::GestureDrag::builder()
        .button(gdk::BUTTON_PRIMARY)
        .propagation_phase(gtk4::PropagationPhase::Capture)
        .build();
    let (c, edges_for_drag) = (popup.clone(), edges.clone());
    let steady: Rc<RefCell<Option<SteadyDrag>>> = Rc::default();
    let steady_begin = steady.clone();
    drag.connect_drag_begin(move |gesture, x, y| {
        let edges = edges_for_drag(x, y);
        if !edges.any() {
            gesture.set_state(gtk4::EventSequenceState::Denied);
            return;
        }
        gesture.set_state(gtk4::EventSequenceState::Claimed);
        let earlier = steady_begin.take();
        if let Some(earlier) = earlier {
            earlier.finish_now();
        }
        c.grab_frame(Grab::Resize(edges), (x, y));
        if edges.left || edges.top {
            let (apply, finish) = (c.clone(), c.clone());
            steady_begin.replace(Some(SteadyDrag::follow(
                &c.window(),
                (edges.left, edges.top),
                move |at| apply.drag_frame(at),
                move || finish.release_frame(),
            )));
        }
    });
    let (c, steady_update) = (popup.clone(), steady.clone());
    drag.connect_drag_update(move |gesture, _, _| {
        if let Some(point) = gesture.point(gesture.current_sequence().as_ref()) {
            match &*steady_update.borrow() {
                Some(steady) => steady.moved(point, gesture.current_event_time()),
                None => c.drag_frame(point),
            }
        }
    });
    let c = popup.clone();
    drag.connect_drag_end(move |_, _, _| match &*steady.borrow() {
        Some(steady) => steady.end(),
        None => c.release_frame(),
    });
    window.add_controller(drag);

    let motion = gtk4::EventControllerMotion::new();
    motion.set_propagation_phase(gtk4::PropagationPhase::Capture);
    let shown = Rc::new(Cell::new(None));
    let weak = window.downgrade();
    motion.connect_motion(move |_, x, y| {
        let name = cursor_name(edges(x, y));
        if shown.replace(name) != name {
            if let Some(window) = weak.upgrade() {
                window.set_cursor_from_name(name);
            }
        }
    });
    window.add_controller(motion);
}

/// Calls `on_size` each time the compositor gives the window a new size.
pub fn follow_size(window: &adw::ApplicationWindow, on_size: Rc<dyn Fn()>) {
    let handler: Rc<RefCell<Option<(gdk::Surface, glib::SignalHandlerId)>>> = Rc::default();
    let connect = move |window: &adw::ApplicationWindow| {
        if let Some((surface, id)) = handler.take() {
            surface.disconnect(id);
        }
        let Some(surface) = window.surface() else {
            return;
        };
        let (on_size, last) = (on_size.clone(), Cell::new((0, 0)));
        let id = surface.connect_layout(move |_, width, height| {
            if last.replace((width, height)) != (width, height) {
                on_size();
            }
        });
        handler.replace(Some((surface, id)));
    };
    if window.is_realized() {
        connect(window);
    }
    window.connect_realize(connect);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_margin_is_an_edge_and_corners_reach_further() {
        let name = |x, y| cursor_name(edges_at(x, y, 460.0, 600.0));
        assert_eq!(name(5.0, 300.0), None);
        assert_eq!(name(4.9, 300.0), Some("w-resize"));
        assert_eq!(name(455.0, 300.0), Some("e-resize"));
        assert_eq!(name(200.0, 0.0), Some("n-resize"));
        assert_eq!(name(200.0, 599.0), Some("s-resize"));
        assert_eq!(name(2.0, 15.0), Some("nw-resize"));
        assert_eq!(name(15.0, 2.0), Some("nw-resize"));
        assert_eq!(name(450.0, 598.0), Some("se-resize"));
        assert_eq!(name(450.0, 2.0), Some("ne-resize"));
        assert_eq!(name(2.0, 590.0), Some("sw-resize"));
        assert_eq!(name(15.0, 15.0), None);
    }
}
