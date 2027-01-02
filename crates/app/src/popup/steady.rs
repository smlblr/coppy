//! Follows the pointer while the window's own left or top edge moves under it (KDE, C-108).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;

/// A position told in the frames after a resize still counts from the old corner. Measured against the
/// new size it is off by the step just made, and the drag feeds itself.
const STILL_FRAMES: u32 = 2;

/// A pointer position in the window's coordinates, and when the compositor told it (ms).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Told {
    at: (f64, f64),
    time: i64,
}

/// A change of the window's size: by how much, and when the compositor moved the corner.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Grown {
    by: (i32, i32),
    time: i64,
}

/// `told` counted from the corner as it is now; a resting pointer is not told again after a move.
fn from_new_corner(told: Told, grown: &[Grown], moving: (bool, bool)) -> (f64, f64) {
    let missed = |moves: bool, by: fn(&Grown) -> i32| {
        let later = grown.iter().filter(|grown| moves && told.time < grown.time);
        f64::from(later.map(by).sum::<i32>())
    };
    (
        told.at.0 + missed(moving.0, |grown| grown.by.0),
        told.at.1 + missed(moving.1, |grown| grown.by.1),
    )
}

type Finish = Box<dyn FnOnce()>;

pub struct SteadyDrag {
    told: Rc<Cell<Option<Told>>>,
    ended: Rc<Cell<bool>>,
    finish: Rc<RefCell<Option<Finish>>>,
}

impl SteadyDrag {
    /// Calls `apply` with the last [`moved`](Self::moved) position once `window` has kept its size;
    /// `finish` once, after [`end`](Self::end) and the last of them. `moving`: the left and the top edge.
    pub fn follow(
        window: &adw::ApplicationWindow,
        moving: (bool, bool),
        apply: impl Fn((f64, f64)) + 'static,
        finish: impl FnOnce() + 'static,
    ) -> Self {
        let drag = Self {
            told: Rc::default(),
            ended: Rc::default(),
            finish: Rc::default(),
        };
        let (told, ended, last) = (drag.told.clone(), drag.ended.clone(), drag.finish.clone());
        let still = Rc::new(Cell::new(0));
        let grown: Rc<RefCell<Vec<Grown>>> = Rc::default();
        // The compositor moves the corner when it gets the frame, which is sent here.
        let sent = window.frame_clock().map(|clock| {
            let size = Cell::new((window.width(), window.height()));
            let (weak, still, grown) = (window.downgrade(), still.clone(), grown.clone());
            let id = clock.connect_after_paint(move |_| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let now = (window.width(), window.height());
                let was = size.replace(now);
                if was != now {
                    still.set(0);
                    grown.borrow_mut().push(Grown {
                        by: (now.0 - was.0, now.1 - was.1),
                        time: glib::monotonic_time() / 1000,
                    });
                }
            });
            (clock, id)
        });
        drag.finish.replace(Some(Box::new(move || {
            if let Some((clock, id)) = sent {
                clock.disconnect(id);
            }
            finish();
        })));
        window.add_tick_callback(move |_, _| {
            if last.borrow().is_none() {
                return glib::ControlFlow::Break;
            }
            still.set(still.get() + 1);
            if still.get() <= STILL_FRAMES {
                return glib::ControlFlow::Continue;
            }
            if let Some(told) = told.take() {
                still.set(0);
                let at = from_new_corner(told, &grown.take(), moving);
                apply(at);
            }
            if !ended.get() {
                return glib::ControlFlow::Continue;
            }
            let finish = last.take();
            if let Some(finish) = finish {
                finish();
            }
            glib::ControlFlow::Break
        });
        drag
    }

    /// The pointer is at `at`, in the window's coordinates; `time` is its event's.
    pub fn moved(&self, at: (f64, f64), time: u32) {
        // GTK repeats the last position after a layout, without an event: nobody moved.
        if time == gtk4::gdk::CURRENT_TIME {
            return;
        }
        // The event's clock is the low 32 bits of this one.
        let now = glib::monotonic_time() / 1000;
        let age = (now as u32).wrapping_sub(time);
        self.told.set(Some(Told {
            at,
            time: now - i64::from(age),
        }));
    }

    pub fn end(&self) {
        self.ended.set(true);
    }

    /// Ends the drag now if it has not finished: a late `finish` would cancel the next grab (R-5.2-4).
    /// A position not yet applied is dropped, because it counts from a corner that is still moving.
    pub fn finish_now(self) {
        let finish = self.finish.take();
        if let Some(finish) = finish {
            finish();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_position_told_before_the_corner_moved_is_counted_from_the_new_one() {
        let grown = [((8, 7), 90), ((3, 0), 100)].map(|(by, time)| Grown { by, time });
        let told = |time| Told {
            at: (-11.0, 20.0),
            time,
        };
        assert_eq!(
            from_new_corner(told(89), &grown, (true, false)),
            (0.0, 20.0)
        );
        assert_eq!(from_new_corner(told(89), &grown, (true, true)), (0.0, 27.0));
        assert_eq!(
            from_new_corner(told(100), &grown, (true, true)),
            (-11.0, 20.0)
        );
    }
}
