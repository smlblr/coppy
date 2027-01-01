//! The popup's desktop side on KDE (ADR-024): presses come from Coppy's KWin script, and the popup is a
//! layer surface, whose place and size belong to the app (§5.9, C-102, C-104).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use futures_lite::{Stream, StreamExt};

use super::bridge::Press;
use crate::placement::{
    Output, Rect, Scene, clamp_to_work_area, popup_position, relative_anchor, resize,
};
use crate::popup::{
    Combo, FocusToken, Grab, OwnFrame, PasteOutcome, PopupBackend, PopupPosition, PresentOutcome,
    PresentRequest, Released, ShortcutEvent, SlideOutcome, Target,
};

/// Where the surface goes. Margins count from the output's edges (C-102); the held edges are the
/// anchored ones, so a new size grows away from them without a jump.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spot {
    pub output: String,
    pub output_geometry: Rect,
    /// Global logical coordinates.
    pub frame: Rect,
    pub hold_right: bool,
    pub hold_bottom: bool,
}

/// The layer surface, which the app's GTK side owns.
pub trait Surface {
    /// The size on screen, or the one the window will map with.
    fn size(&self) -> (i32, i32);
    /// The smallest size a resize may reach.
    fn min_size(&self) -> (i32, i32);
    /// The output the surface is on.
    fn output(&self) -> Option<(String, Rect)>;
    /// `None`: no anchors, KWin centres it in the free area of its active output.
    fn set_spot(&self, spot: Option<&Spot>);
    fn resize(&self, size: (i32, i32));
}

struct Dragging {
    grab: Grab,
    /// The frame and the pointer, in global coordinates, when the drag began.
    frame: Rect,
    pointer: (f64, f64),
}

struct Inner {
    surface: Box<dyn Surface>,
    presses: async_channel::Receiver<Press>,
    moved_tx: async_channel::Sender<(f64, f64)>,
    moved_rx: async_channel::Receiver<(f64, f64)>,
    last_press: RefCell<Option<Press>>,
    tokens: Cell<u32>,
    /// The output and the place the popup was last put; `None` while KWin centres it.
    spot: RefCell<Option<(Output, Spot)>>,
    dragging: RefCell<Option<Dragging>>,
}

#[derive(Clone)]
pub struct KdePopup(Rc<Inner>);

impl KdePopup {
    pub fn new(surface: Box<dyn Surface>, presses: async_channel::Receiver<Press>) -> Self {
        let (moved_tx, moved_rx) = async_channel::unbounded();
        Self(Rc::new(Inner {
            surface,
            presses,
            moved_tx,
            moved_rx,
            last_press: RefCell::default(),
            tokens: Cell::new(0),
            spot: RefCell::default(),
            dragging: RefCell::default(),
        }))
    }

    /// Remembers the session the press saw and names its window with a fresh token.
    fn on_press(&self, press: Press) -> ShortcutEvent {
        tracing::info!(
            pointer = ?press.pointer,
            work_area = ?press.outputs[press.output].work_area,
            "kde: shortcut pressed"
        );
        let token = self.0.tokens.get().checked_add(1).unwrap_or(1);
        self.0.tokens.set(token);
        let window = press.window.clone();
        let event = ShortcutEvent {
            target: Target {
                token: FocusToken(window.as_ref().map_or(0, |_| token)),
                app_id: window
                    .as_ref()
                    .map(|w| w.app_id.clone())
                    .unwrap_or_default(),
                wm_class: window.map(|w| w.resource_class).unwrap_or_default(),
                is_terminal: false,
            },
            pointer: press.pointer,
        };
        *self.0.last_press.borrow_mut() = Some(press);
        event
    }

    fn put(&self, output: Output, frame: Rect, hold_right: bool, hold_bottom: bool) {
        let spot = Spot {
            output: output.name.clone(),
            output_geometry: output.geometry,
            frame,
            hold_right,
            hold_bottom,
        };
        self.0.surface.set_spot(Some(&spot));
        *self.0.spot.borrow_mut() = Some((output, spot));
    }

    fn current(&self) -> Option<(Output, Spot)> {
        self.0.spot.borrow().clone()
    }

    /// The frame on screen now: its size is the surface's, its held corner the spot's.
    fn frame(&self, spot: &Spot) -> Rect {
        let (width, height) = self.0.surface.size();
        Rect::new(
            if spot.hold_right {
                spot.frame.right() - width
            } else {
                spot.frame.x
            },
            if spot.hold_bottom {
                spot.frame.bottom() - height
            } else {
                spot.frame.y
            },
            width,
            height,
        )
    }
}

impl OwnFrame for KdePopup {
    fn place(&self, request: &PresentRequest, pointer: Option<(i32, i32)>) {
        self.0.dragging.take();
        let size = self.0.surface.size();
        let placed = self.0.last_press.borrow().as_ref().map(|press| {
            let scene = Scene {
                pointer: pointer.unwrap_or(press.pointer),
                pointer_output: press.output,
                outputs: &press.outputs,
                target: press.window.as_ref().map(|window| window.frame),
            };
            let mut request = request.clone();
            if pointer.is_none() {
                request.position = PopupPosition::Center;
            }
            let at = popup_position(&request, &scene, size);
            (
                press.outputs[at.output].clone(),
                Rect::new(at.x, at.y, size.0, size.1),
            )
        });
        match placed {
            Some((output, frame)) => self.put(output, frame, false, false),
            None => {
                self.0.spot.take();
                self.0.surface.set_spot(None);
            }
        }
    }

    fn max_height(&self) -> Option<i32> {
        self.0
            .spot
            .borrow()
            .as_ref()
            .map(|(output, _)| output.work_area.height)
    }

    fn fit(&self) {
        if self.0.dragging.borrow().is_some() {
            return;
        }
        let Some((output, spot)) = self.current() else {
            return;
        };
        let frame = self.frame(&spot);
        let (x, y) = clamp_to_work_area(
            (frame.x, frame.y),
            (frame.width, frame.height),
            output.work_area,
        );
        if (x, y) != (frame.x, frame.y) {
            self.put(
                output,
                Rect::new(x, y, frame.width, frame.height),
                spot.hold_right,
                spot.hold_bottom,
            );
        }
    }

    fn grab(&self, grab: Grab, at: (f64, f64)) {
        if self.0.spot.borrow().is_none() {
            // KWin centred it: where exactly is not told, so it is taken over in the output's middle.
            let Some((name, geometry)) = self.0.surface.output() else {
                return;
            };
            let (width, height) = self.0.surface.size();
            let output = Output {
                name,
                geometry,
                work_area: geometry,
            };
            let frame = Rect::new(
                geometry.x + (geometry.width - width) / 2,
                geometry.y + (geometry.height - height) / 2,
                width,
                height,
            );
            self.put(output, frame, false, false);
        }
        let Some((output, spot)) = self.current() else {
            return;
        };
        let frame = self.frame(&spot);
        if let Grab::Resize(edges) = grab {
            self.put(output, frame, edges.left, edges.top);
        }
        *self.0.dragging.borrow_mut() = Some(Dragging {
            grab,
            frame,
            pointer: (f64::from(frame.x) + at.0, f64::from(frame.y) + at.1),
        });
    }

    fn drag(&self, to: (f64, f64)) {
        let Some((output, spot)) = self.current() else {
            return;
        };
        let now = self.frame(&spot);
        let (grab, start, by) = {
            let dragging = self.0.dragging.borrow();
            let Some(Dragging {
                grab,
                frame,
                pointer,
            }) = dragging.as_ref()
            else {
                return;
            };
            // The surface moves under the pointer: only global coordinates hold still.
            let by = (
                (f64::from(now.x) + to.0 - pointer.0).round() as i32,
                (f64::from(now.y) + to.1 - pointer.1).round() as i32,
            );
            (*grab, *frame, by)
        };
        match grab {
            Grab::Move => {
                let (x, y) = clamp_to_work_area(
                    (start.x + by.0, start.y + by.1),
                    (now.width, now.height),
                    output.work_area,
                );
                let frame = Rect::new(x, y, now.width, now.height);
                self.put(output, frame, spot.hold_right, spot.hold_bottom);
            }
            Grab::Resize(edges) => {
                let min = self.0.surface.min_size();
                let frame = resize(start, edges, by, min, output.work_area);
                self.0.surface.resize((frame.width, frame.height));
                self.put(output, frame, edges.left, edges.top);
            }
        }
    }

    fn release(&self) -> Option<Released> {
        let dragging = self.0.dragging.take()?;
        let (output, spot) = self.current()?;
        match dragging.grab {
            Grab::Move => {
                let list = self.frame(&spot);
                let _ = self
                    .0
                    .moved_tx
                    .try_send(relative_anchor(list, output.work_area));
                Some(Released::Moved)
            }
            Grab::Resize(edges) => {
                let frame = spot.frame;
                // Later sizes follow the content again, which grows downwards.
                self.put(output, frame, false, false);
                Some(Released::Resized {
                    width: (edges.left || edges.right).then_some(frame.width),
                    height: (edges.top || edges.bottom).then_some(frame.height),
                })
            }
        }
    }
}

impl PopupBackend for KdePopup {
    fn shortcut_events(&self) -> impl Stream<Item = ShortcutEvent> {
        let popup = self.clone();
        self.0
            .presses
            .clone()
            .map(move |press| popup.on_press(press))
    }

    fn moved_events(&self) -> impl Stream<Item = (f64, f64)> {
        self.0.moved_rx.clone()
    }

    /// Placed before it was shown, by [`OwnFrame::place`].
    async fn present(&self, _request: &PresentRequest) -> PresentOutcome {
        PresentOutcome::Placed
    }

    /// Fake input arrives with TASK-5.3.1; until then a selection copies.
    async fn paste(&self, _target: &Target, _combo: Combo) -> PasteOutcome {
        PasteOutcome::NoTarget
    }

    async fn slide(&self, _extra_width: i32) -> SlideOutcome {
        SlideOutcome::NoWindow
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::kde::bridge::PressWindow;
    use crate::placement::Edges;

    #[derive(Clone, Default)]
    struct Fake {
        size: Rc<Cell<(i32, i32)>>,
        spot: Rc<RefCell<Option<Spot>>>,
    }

    impl Surface for Fake {
        fn size(&self) -> (i32, i32) {
            self.size.get()
        }
        fn min_size(&self) -> (i32, i32) {
            (210, 200)
        }
        fn output(&self) -> Option<(String, Rect)> {
            Some(("DP-1".into(), Rect::new(0, 0, 1920, 1080)))
        }
        fn set_spot(&self, spot: Option<&Spot>) {
            *self.spot.borrow_mut() = spot.cloned();
        }
        fn resize(&self, size: (i32, i32)) {
            self.size.set(size);
        }
    }

    impl Fake {
        fn frame(&self) -> Rect {
            self.spot.borrow().as_ref().unwrap().frame
        }
    }

    fn popup(size: (i32, i32)) -> (KdePopup, Fake) {
        let fake = Fake::default();
        fake.size.set(size);
        let (_, presses) = async_channel::bounded(1);
        (KdePopup::new(Box::new(fake.clone()), presses), fake)
    }

    fn press(pointer: (i32, i32)) -> Press {
        Press {
            pointer,
            output: 0,
            outputs: vec![Output {
                name: "DP-1".into(),
                geometry: Rect::new(0, 0, 1920, 1080),
                work_area: Rect::new(0, 30, 1920, 1000),
            }],
            window: Some(PressWindow {
                id: "{1}".into(),
                app_id: "org.kde.kate".into(),
                resource_class: "kate".into(),
                frame: Rect::new(100, 100, 600, 400),
            }),
        }
    }

    fn cursor() -> PresentRequest {
        PresentRequest {
            position: PopupPosition::Cursor,
            anchor: (0, 0),
            screen: 0,
            rel: (0.5, 0.8),
        }
    }

    fn opened(pointer: (i32, i32), size: (i32, i32)) -> (KdePopup, Fake) {
        let (popup, fake) = popup(size);
        let event = popup.on_press(press(pointer));
        popup.place(&cursor(), Some(event.pointer));
        (popup, fake)
    }

    #[test]
    fn a_press_names_its_window_with_a_fresh_token() {
        let (popup, _) = popup((460, 600));
        let first = popup.on_press(press((10, 10)));
        assert_eq!(first.target.app_id, "org.kde.kate");
        assert_eq!(first.target.wm_class, "kate");
        assert_ne!(first.target.token, FocusToken(0));
        let second = popup.on_press(press((10, 10)));
        assert_ne!(first.target.token, second.target.token);
        let nowhere = popup.on_press(Press {
            window: None,
            ..press((10, 10))
        });
        assert_eq!(nowhere.target.token, FocusToken(0));
    }

    #[test]
    fn without_a_press_it_is_centred() {
        let (popup, fake) = popup((460, 600));
        popup.place(&cursor(), None);
        assert_eq!(*fake.spot.borrow(), None, "KWin centres it");
        popup.on_press(press((10, 10)));
        popup.place(&cursor(), None);
        assert_eq!(fake.frame(), Rect::new(730, 230, 460, 600));
    }

    #[test]
    fn a_taller_popup_moves_up_and_a_shorter_one_stays() {
        let (popup, fake) = opened((500, 900), (460, 200));
        assert_eq!(fake.frame().y, 830);
        fake.size.set((460, 700));
        popup.fit();
        assert_eq!(fake.frame().y, 330);
        fake.size.set((460, 300));
        popup.fit();
        assert_eq!(fake.frame().y, 330, "typing must not move the search field");
        assert_eq!(popup.max_height(), Some(1000));
    }

    #[test]
    fn a_drag_follows_the_pointer_and_reports_where_it_ended() {
        let (popup, fake) = opened((484, 284), (460, 600));
        assert_eq!(fake.frame(), Rect::new(500, 300, 460, 600));
        popup.grab(Grab::Move, (20.0, 10.0));
        popup.drag((50.0, 30.0));
        assert_eq!((fake.frame().x, fake.frame().y), (530, 320));
        // The surface moved by (30, 20), so a still pointer is back at the grabbed point.
        popup.drag((20.0, 10.0));
        assert_eq!((fake.frame().x, fake.frame().y), (530, 320));
        popup.drag((-9000.0, 9000.0));
        assert_eq!((fake.frame().x, fake.frame().y), (0, 430), "work area");
        assert_eq!(popup.release(), Some(Released::Moved));
        let (x, y) = popup.0.moved_rx.try_recv().unwrap();
        assert!((x - 230.0 / 1920.0).abs() < 1e-9 && (y - 0.4).abs() < 1e-9);
        popup.drag((0.0, 0.0));
        assert_eq!(fake.frame().x, 0, "no drag after the release");
    }

    #[test]
    fn a_left_edge_drag_holds_the_right_edge() {
        let (popup, fake) = opened((484, 284), (460, 600));
        let edges = Edges {
            left: true,
            ..Edges::default()
        };
        popup.grab(Grab::Resize(edges), (2.0, 100.0));
        assert!(fake.spot.borrow().as_ref().unwrap().hold_right);
        popup.drag((-58.0, 130.0));
        assert_eq!(fake.frame(), Rect::new(440, 300, 520, 600));
        // The left edge is under the pointer again.
        popup.drag((2.0, 130.0));
        assert_eq!(fake.frame(), Rect::new(440, 300, 520, 600));
        assert_eq!(
            popup.release(),
            Some(Released::Resized {
                width: Some(520),
                height: None
            })
        );
        let spot = fake.spot.borrow().clone().unwrap();
        assert!(!spot.hold_right && spot.frame.x == 440);
    }

    #[test]
    fn a_popup_kwin_centred_can_be_dragged() {
        let (popup, fake) = popup((460, 600));
        popup.place(&cursor(), None);
        popup.grab(Grab::Move, (5.0, 5.0));
        popup.drag((15.0, 5.0));
        assert_eq!(fake.frame(), Rect::new(740, 240, 460, 600));
    }
}
