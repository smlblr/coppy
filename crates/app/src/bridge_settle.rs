//! The 2 s settle rule shared by Welcome and the popup banner (TASK-3.2.2/3.2.3): GNOME
//! disables and re-enables every extension on a screen lock, so a non-Ok bridge view that lasts
//! for a moment must not be shown as the user's state.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use crate::banner::BridgeView;

type SettleCallback = Rc<dyn Fn(BridgeView)>;

#[derive(Clone)]
pub struct BridgeSettle {
    state: Rc<State>,
}

struct State {
    generation: Cell<u64>,
    current: RefCell<BridgeView>,
    callback: RefCell<Option<SettleCallback>>,
}

impl BridgeSettle {
    pub fn new(initial: BridgeView) -> Self {
        Self {
            state: Rc::new(State {
                generation: Cell::new(0),
                current: RefCell::new(initial),
                callback: RefCell::new(None),
            }),
        }
    }

    pub fn set_callback(&self, callback: SettleCallback) {
        *self.state.callback.borrow_mut() = Some(callback);
    }

    #[allow(dead_code)] // Welcome reads its own settled view through its existing state
    pub fn current(&self) -> BridgeView {
        self.state.current.borrow().clone()
    }

    pub fn update(&self, view: BridgeView) {
        if matches!(view, BridgeView::Transient | BridgeView::NotGnome) {
            return;
        }
        // Item 23 is fixed for the run, so it has no lock-screen flap to wait out (C-085).
        if matches!(view, BridgeView::Ok | BridgeView::Unsupported) {
            self.state.generation.set(self.state.generation.get() + 1);
            self.state.current.replace(view.clone());
            if let Some(callback) = self.state.callback.borrow().as_ref() {
                callback(view);
            }
            return;
        }
        let generation = self.state.generation.get() + 1;
        self.state.generation.set(generation);
        let weak = Rc::downgrade(&self.state);
        gtk4::glib::timeout_add_local(Duration::from_secs(2), move || {
            let Some(state) = weak.upgrade() else {
                return gtk4::glib::ControlFlow::Break;
            };
            if state.generation.get() != generation {
                return gtk4::glib::ControlFlow::Break;
            }
            state.current.replace(view.clone());
            if let Some(callback) = state.callback.borrow().as_ref() {
                callback(view.clone());
            }
            gtk4::glib::ControlFlow::Break
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unsupported_desktop_and_a_recovery_show_at_once() {
        let settle = BridgeSettle::new(BridgeView::Transient);
        let seen: Rc<RefCell<Vec<BridgeView>>> = Rc::default();
        let sink = seen.clone();
        settle.set_callback(Rc::new(move |view| sink.borrow_mut().push(view)));
        settle.update(BridgeView::Unsupported);
        settle.update(BridgeView::Transient);
        assert_eq!(settle.current(), BridgeView::Unsupported);
        settle.update(BridgeView::Ok);
        assert_eq!(*seen.borrow(), [BridgeView::Unsupported, BridgeView::Ok]);
    }
}
