//! The popup's desktop side on KDE (ADR-024): presses come from Coppy's KWin script, and the popup is a
//! layer surface, whose place and size belong to the app (§5.9, C-102, C-104).

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::rc::Rc;
use std::sync::PoisonError;
use std::time::Duration;

use futures_lite::{Stream, StreamExt};

use super::bridge::{KWinLink, Press, SharedActive, SharedOutputs};
use super::paste::{FakeInput, SendError};
use crate::placement::{
    Output, Rect, Scene, Side, clamp_to_work_area, list_frame, popup_position, relative_anchor,
    resize, resize_pane, slide,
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
    fn is_shown(&self) -> bool;
    /// The size on screen, or the one the window will map with.
    fn size(&self) -> (i32, i32);
    /// The smallest size a resize may reach.
    fn min_size(&self) -> (i32, i32);
    /// The output the surface is on.
    fn output(&self) -> Option<(String, Rect)>;
    /// An output with this name and geometry is still connected.
    fn has_output(&self, name: &str, geometry: Rect) -> bool;
    /// `None`: no anchors, KWin centres it in the free area of its active output.
    fn set_spot(&self, spot: Option<&Spot>);
    fn resize(&self, size: (i32, i32));
    /// The list's own width, which the window alone does not change.
    fn set_list_width(&self, width: i32);
}

/// How long KWin may take to give the focus back to the target (§11.3).
const FOCUS_RETURN: Duration = Duration::from_millis(500);

/// The preview pane is open: what its closing restores.
#[derive(Clone, Copy)]
struct Pane {
    side: Side,
    pre_x: i32,
    pre_width: i32,
    /// How much wider than `pre_width` the popup was asked to be.
    extra: i32,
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
    active: SharedActive,
    outputs: SharedOutputs,
    input: FakeInput,
    /// §15 item 25 is logged once per run.
    refusal_logged: Cell<bool>,
    moved_tx: async_channel::Sender<(f64, f64)>,
    moved_rx: async_channel::Receiver<(f64, f64)>,
    last_press: RefCell<Option<Press>>,
    tokens: Cell<u32>,
    /// The window the last token stands for.
    target: RefCell<Option<String>>,
    /// The output and the place the popup was last put; `None` while KWin centres it.
    spot: RefCell<Option<(Output, Spot)>>,
    dragging: RefCell<Option<Dragging>>,
    pane: Cell<Option<Pane>>,
}

#[derive(Clone)]
pub struct KdePopup(Rc<Inner>);

impl KdePopup {
    pub fn new(surface: Box<dyn Surface>, link: &KWinLink) -> Self {
        let (moved_tx, moved_rx) = async_channel::unbounded();
        Self(Rc::new(Inner {
            surface,
            presses: link.presses.clone(),
            active: link.active.clone(),
            outputs: link.outputs.clone(),
            input: FakeInput::default(),
            refusal_logged: Cell::new(false),
            moved_tx,
            moved_rx,
            last_press: RefCell::default(),
            tokens: Cell::new(0),
            target: RefCell::default(),
            spot: RefCell::default(),
            dragging: RefCell::default(),
            pane: Cell::new(None),
        }))
    }

    /// Remembers the session the press saw and names its window with a fresh token.
    fn on_press(&self, press: Press) -> ShortcutEvent {
        tracing::info!(
            pointer = ?press.pointer,
            work_area = ?press.outputs[press.output].work_area,
            "kde: shortcut pressed"
        );
        // Cycling: the popup has the focus, so this press knows no window, and the paste still needs the
        // one the popup was opened from (C-118).
        if self.0.surface.is_shown() {
            return ShortcutEvent {
                target: Target {
                    token: FocusToken(0),
                    app_id: String::new(),
                    wm_class: String::new(),
                    is_terminal: false,
                },
                pointer: press.pointer,
            };
        }
        let window = press.window.clone();
        let event = ShortcutEvent {
            target: self.name_target(window.map(|w| (w.id, w.app_id, w.resource_class))),
            pointer: press.pointer,
        };
        *self.0.last_press.borrow_mut() = Some(press);
        event
    }

    /// A fresh token for `window`, given as its id, app id and resource class; older tokens lose theirs.
    fn name_target(&self, window: Option<(String, String, String)>) -> Target {
        let token = self.0.tokens.get().checked_add(1).unwrap_or(1);
        self.0.tokens.set(token);
        let named = window.is_some();
        let (id, app_id, wm_class) = window.unwrap_or_default();
        *self.0.target.borrow_mut() = named.then_some(id);
        Target {
            token: FocusToken(if named { token } else { 0 }),
            app_id,
            wm_class,
            is_terminal: false,
        }
    }

    /// The target of an opening without a press. Focused or not: the paste waits for its focus to return.
    pub fn last_active_target(&self) -> Target {
        let active = self.0.active.get();
        self.name_target((!active.id.is_empty()).then_some((
            active.id,
            active.app_id,
            active.resource_class,
        )))
    }

    /// Pastes into the window that has the focus now, without a popup in between (`coppy select --paste`).
    pub async fn paste_into_active(
        &self,
        combo_for: impl FnOnce(&Target) -> Combo,
    ) -> PasteOutcome {
        let Some(active) = self.0.active.focused() else {
            return PasteOutcome::NoTarget;
        };
        let combo = combo_for(&Target {
            token: FocusToken(0),
            app_id: active.app_id,
            wm_class: active.resource_class,
            is_terminal: false,
        });
        self.send_key(&active.id, combo).await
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

    /// The frame an open pane was asked to have: GTK widens the surface for a wider pane by itself, a
    /// frame before the slide for it arrives.
    fn asked(&self, spot: &Spot, pane: Pane, area: Rect) -> Rect {
        let frame = self.frame(spot);
        let width = (pane.pre_width + pane.extra).min(area.width);
        let x = if spot.hold_right {
            frame.right() - width
        } else {
            frame.x
        };
        Rect { x, width, ..frame }
    }

    /// The list's part of `frame`.
    fn list(&self, frame: Rect) -> Rect {
        list_frame(
            frame,
            self.0.pane.get().map(|pane| (pane.pre_width, pane.side)),
        )
    }

    /// The window `token` stands for.
    fn window_of(&self, token: FocusToken) -> Option<String> {
        let window = self.0.target.borrow().clone()?;
        (token.0 == self.0.tokens.get()).then_some(window)
    }

    /// Call it before the popup closes and await it after: only a report made after the call says that the
    /// focus came back (C-113).
    pub fn paste_on_return(
        &self,
        target: &Target,
        combo: Combo,
    ) -> impl Future<Output = PasteOutcome> + 'static {
        let (popup, window) = (self.clone(), self.window_of(target.token));
        let mark = self.0.active.reports();
        async move {
            let Some(window) = window else {
                return PasteOutcome::NoTarget;
            };
            let returned = async {
                popup.0.active.returned_to(&window, mark).await;
                true
            };
            let late = async {
                async_io::Timer::after(FOCUS_RETURN).await;
                false
            };
            if !futures_lite::future::or(returned, late).await {
                return PasteOutcome::Timeout;
            }
            popup.send_key(&window, combo).await
        }
    }

    /// Sends `combo` once the user's modifiers are up, if `window` still has the focus then.
    async fn send_key(&self, window: &str, combo: Combo) -> PasteOutcome {
        if combo == Combo::None {
            return PasteOutcome::Focused;
        }
        let (active, window) = (self.0.active.clone(), window.to_string());
        let focused = move || active.focused().is_some_and(|active| active.id == window);
        match self.0.input.send(combo, focused).await {
            Ok(()) => PasteOutcome::Pasted,
            Err(SendError::FocusMoved) => PasteOutcome::NoTarget,
            Err(SendError::NotOffered) => {
                if !self.0.refusal_logged.replace(true) {
                    tracing::warn!(
                        "kde paste: KWin does not offer fake input; selections only copy"
                    );
                }
                PasteOutcome::NoTarget
            }
            Err(SendError::ModifiersHeld) => PasteOutcome::Timeout,
            Err(SendError::Connection) => PasteOutcome::Failed,
        }
    }

    /// At the panel icon that was clicked, in the work area KWin last reported (§5.9).
    fn beside_icon(&self, request: &PresentRequest, size: (i32, i32)) -> Option<(Output, Rect)> {
        let outputs = self
            .0
            .outputs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let clicked = outputs.iter().position(|output| {
            let (x, y) = request.anchor;
            let area = output.geometry;
            (area.x..area.right()).contains(&x) && (area.y..area.bottom()).contains(&y)
        })?;
        let scene = Scene {
            pointer: request.anchor,
            pointer_output: clicked,
            outputs: &outputs,
            target: None,
        };
        let at = popup_position(request, &scene, size);
        Some((
            outputs[at.output].clone(),
            Rect::new(at.x, at.y, size.0, size.1),
        ))
    }

    /// KWin centred the popup and does not tell where: it is taken over in the output's middle.
    fn take_over(&self) -> Option<(Output, Spot)> {
        if self.0.spot.borrow().is_none() {
            let (name, geometry) = self.0.surface.output()?;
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
        self.current()
    }
}

impl OwnFrame for KdePopup {
    fn place(&self, request: &PresentRequest, pointer: Option<(i32, i32)>) {
        self.0.dragging.take();
        self.0.pane.set(None);
        let size = self.0.surface.size();
        if request.position == PopupPosition::PanelIcon && request.anchor != (0, 0) {
            if let Some((output, frame)) = self.beside_icon(request, size) {
                self.put(output, frame, false, false);
                return;
            }
        }
        let last_press = self.0.last_press.borrow();
        // Without a press of its own, an opening trusts the last one only while its output is there.
        let press = last_press.as_ref().filter(|press| {
            let output = &press.outputs[press.output];
            pointer.is_some() || self.0.surface.has_output(&output.name, output.geometry)
        });
        let placed = press.map(|press| {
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

    fn max_size(&self) -> Option<(i32, i32)> {
        self.0
            .spot
            .borrow()
            .as_ref()
            .map(|(output, _)| (output.work_area.width, output.work_area.height))
    }

    fn pane_room(&self) -> Option<i32> {
        let pane = self.0.pane.get()?;
        let (output, spot) = self.current()?;
        let frame = self.asked(&spot, pane, output.work_area);
        Some(match pane.side {
            Side::Left => frame.x - output.work_area.x,
            Side::Right => output.work_area.right() - frame.right(),
        })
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
        let Some((output, spot)) = self.take_over() else {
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
                if edges.left || edges.right {
                    self.0.surface.set_list_width(frame.width);
                }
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
                let list = self.list(self.frame(&spot));
                if let Some(pane) = self.0.pane.get() {
                    self.0.pane.set(Some(Pane {
                        pre_x: list.x,
                        ..pane
                    }));
                }
                let _ = self
                    .0
                    .moved_tx
                    .try_send(relative_anchor(list, output.work_area));
                Some(Released::Moved)
            }
            Grab::Resize(_) => {
                let (frame, was) = (spot.frame, dragging.frame);
                // Later sizes follow the content again, which grows downwards.
                self.put(output, frame, false, false);
                Some(Released::Resized {
                    width: (frame.width != was.width).then_some(frame.width),
                    height: (frame.height != was.height).then_some(frame.height),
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

    async fn paste(&self, target: &Target, combo: Combo) -> PasteOutcome {
        self.paste_on_return(target, combo).await
    }

    /// The width and the held edge change together, and the held edge is the list's: the list stays
    /// where it is in every frame.
    async fn slide(&self, extra_width: i32) -> SlideOutcome {
        let Some((output, spot)) = self.take_over() else {
            return SlideOutcome::NoWindow;
        };
        let (frame, area) = (self.frame(&spot), output.work_area);
        let (to, side, pane) = match self.0.pane.get() {
            // The divider moves; GNOME's shell tells this from a closing by its own state.
            Some(pane) if pane.extra + extra_width > 0 => {
                let extra = pane.extra + extra_width;
                let asked = self.asked(&spot, pane, area);
                let to = resize_pane(asked, area, extra_width, pane.side);
                (to, pane.side, Some(Pane { extra, ..pane }))
            }
            Some(pane) => {
                let (pre_x, pre_width) = (Some(pane.pre_x), Some(pane.pre_width));
                let (to, side) = slide(frame, area, extra_width, Some(pane.side), pre_x, pre_width);
                (to, side, None)
            }
            None => {
                let (to, side) = slide(frame, area, extra_width, None, None, None);
                let pane = (extra_width > 0).then_some(Pane {
                    side,
                    pre_x: frame.x,
                    pre_width: frame.width,
                    extra: extra_width,
                });
                // A trim after a closing keeps the edge that closing held.
                let held = if spot.hold_right {
                    Side::Left
                } else {
                    Side::Right
                };
                (to, if pane.is_some() { side } else { held }, pane)
            }
        };
        self.0.pane.set(pane);
        self.put(output, to, side == Side::Left, spot.hold_bottom);
        self.0.surface.resize((to.width, to.height));
        match side {
            Side::Right => SlideOutcome::Right,
            Side::Left => SlideOutcome::Left,
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::time::Instant;

    use futures_lite::future::block_on;

    use super::*;
    use crate::kde::bridge::{ActiveWindow, PressWindow};
    use crate::placement::Edges;

    #[derive(Clone, Default)]
    struct Fake {
        size: Rc<Cell<(i32, i32)>>,
        spot: Rc<RefCell<Option<Spot>>>,
        unplugged: Rc<Cell<bool>>,
        shown: Rc<Cell<bool>>,
    }

    impl Surface for Fake {
        fn is_shown(&self) -> bool {
            self.shown.get()
        }
        fn size(&self) -> (i32, i32) {
            self.size.get()
        }
        fn min_size(&self) -> (i32, i32) {
            (210, 200)
        }
        fn output(&self) -> Option<(String, Rect)> {
            Some(("DP-1".into(), Rect::new(0, 0, 1920, 1080)))
        }
        fn has_output(&self, name: &str, geometry: Rect) -> bool {
            !self.unplugged.get() && self.output() == Some((name.into(), geometry))
        }
        fn set_spot(&self, spot: Option<&Spot>) {
            *self.spot.borrow_mut() = spot.cloned();
        }
        fn resize(&self, size: (i32, i32)) {
            self.size.set(size);
        }
        fn set_list_width(&self, _width: i32) {}
    }

    impl Fake {
        fn frame(&self) -> Rect {
            self.spot.borrow().as_ref().unwrap().frame
        }
    }

    fn popup(size: (i32, i32)) -> (KdePopup, Fake) {
        let fake = Fake::default();
        fake.size.set(size);
        let popup = KdePopup::new(Box::new(fake.clone()), &KWinLink::unserved());
        (popup, fake)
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

    fn now_active(popup: &KdePopup, id: &str) {
        popup.0.active.set(ActiveWindow {
            id: id.into(),
            ..ActiveWindow::default()
        });
    }

    #[test]
    fn a_paste_waits_for_a_report_made_after_it_was_asked_for() {
        let (popup, _) = popup((460, 600));
        let target = popup.on_press(press((10, 10))).target;
        // Reported with the press: the popup has the focus now, and KWin never says so.
        now_active(&popup, "{1}");
        let started = Instant::now();
        let paste = popup.paste_on_return(&target, Combo::None);
        assert_eq!(block_on(paste), PasteOutcome::Timeout);
        assert!(started.elapsed() >= FOCUS_RETURN);

        let paste = popup.paste_on_return(&target, Combo::None);
        now_active(&popup, "{2}");
        assert_eq!(block_on(paste), PasteOutcome::Timeout, "another window");

        let paste = popup.paste_on_return(&target, Combo::None);
        now_active(&popup, "{1}");
        assert_eq!(block_on(paste), PasteOutcome::Focused);
    }

    #[test]
    fn a_paste_for_an_older_press_has_no_target() {
        let (popup, _) = popup((460, 600));
        let old = popup.on_press(press((10, 10))).target;
        popup.on_press(press((10, 10)));
        let paste = popup.paste_on_return(&old, Combo::None);
        now_active(&popup, "{1}");
        assert_eq!(block_on(paste), PasteOutcome::NoTarget);
    }

    #[test]
    fn a_press_while_the_popup_is_open_keeps_its_target() {
        let (popup, fake) = popup((460, 600));
        let target = popup.on_press(press((10, 10))).target;
        fake.shown.set(true);
        popup.on_press(Press {
            window: None,
            ..press((10, 10))
        });
        let paste = popup.paste_on_return(&target, Combo::None);
        now_active(&popup, "{1}");
        assert_eq!(block_on(paste), PasteOutcome::Focused);
    }

    #[test]
    fn a_paste_without_a_popup_goes_only_to_a_focused_window() {
        let (popup, _) = popup((460, 600));
        let paste = || block_on(popup.paste_into_active(|_| Combo::None));
        assert_eq!(paste(), PasteOutcome::NoTarget, "no window reported");
        now_active(&popup, "{1}");
        assert_eq!(paste(), PasteOutcome::Focused);
        popup.0.active.lost_focus();
        assert_eq!(paste(), PasteOutcome::NoTarget, "a panel is active");
        popup.0.active.set(ActiveWindow {
            unidentified: true,
            ..ActiveWindow::default()
        });
        assert_eq!(paste(), PasteOutcome::NoTarget, "unidentified");
    }

    #[test]
    fn an_opening_without_a_press_targets_the_last_window() {
        let (popup, _) = popup((460, 600));
        assert_eq!(popup.last_active_target().token, FocusToken(0));
        now_active(&popup, "{1}");
        popup.0.active.lost_focus();
        let target = popup.last_active_target();
        let paste = popup.paste_on_return(&target, Combo::None);
        now_active(&popup, "{1}");
        assert_eq!(block_on(paste), PasteOutcome::Focused);
    }

    #[test]
    fn without_a_press_it_is_centred() {
        let (popup, fake) = popup((460, 600));
        popup.place(&cursor(), None);
        assert_eq!(*fake.spot.borrow(), None, "KWin centres it");
        popup.on_press(press((10, 10)));
        popup.place(&cursor(), None);
        assert_eq!(fake.frame(), Rect::new(730, 230, 460, 600));
        fake.unplugged.set(true);
        popup.place(&cursor(), None);
        assert_eq!(*fake.spot.borrow(), None, "the last press's output is gone");
    }

    #[test]
    fn a_panel_click_opens_at_the_icon_beside_the_panel() {
        let at_icon = |anchor| PresentRequest {
            position: PopupPosition::PanelIcon,
            anchor,
            ..cursor()
        };
        let (popup, fake) = popup((460, 600));
        popup.place(&at_icon((1800, 15)), None);
        assert_eq!(*fake.spot.borrow(), None, "no work area reported: centred");
        *popup.0.outputs.lock().unwrap() = press((0, 0)).outputs;
        // A panel of 30 px above the work area and one of 50 px below it.
        popup.place(&at_icon((1800, 15)), None);
        assert_eq!(fake.frame(), Rect::new(1460, 30, 460, 600), "top panel");
        popup.place(&at_icon((300, 1060)), None);
        assert_eq!(fake.frame(), Rect::new(300, 430, 460, 600), "bottom panel");
        popup.place(&at_icon((5000, 15)), None);
        assert_eq!(*fake.spot.borrow(), None, "no such output: centred");
    }

    #[test]
    fn a_click_on_an_edge_reports_no_new_size() {
        let (popup, _) = opened((484, 284), (460, 320));
        let corner = Edges {
            right: true,
            bottom: true,
            ..Edges::default()
        };
        popup.grab(Grab::Resize(corner), (458.0, 318.0));
        assert_eq!(
            popup.release(),
            Some(Released::Resized {
                width: None,
                height: None
            })
        );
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
        assert_eq!(popup.max_size(), Some((1920, 1000)));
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

    fn slid(popup: &KdePopup, by: i32) -> SlideOutcome {
        block_on(popup.slide(by))
    }

    #[test]
    fn a_slide_to_the_left_holds_the_lists_edge_and_closing_restores_the_frame() {
        let (popup, fake) = popup((460, 600));
        popup.on_press(press((1900, 200)));
        popup.place(&cursor(), Some((1900, 200)));
        let before = fake.frame();
        assert_eq!(before.right(), 1920);

        assert_eq!(slid(&popup, 411), SlideOutcome::Left);
        assert_eq!(fake.frame(), Rect::new(1049, before.y, 871, 600));
        assert!(fake.spot.borrow().as_ref().unwrap().hold_right);
        // The divider, both ways.
        assert_eq!(slid(&popup, 40), SlideOutcome::Left);
        assert_eq!(slid(&popup, -90), SlideOutcome::Left);
        assert_eq!(fake.frame(), Rect::new(1099, before.y, 821, 600));
        assert_eq!(popup.pane_room(), Some(1099));
        // A drag meanwhile stores the list's place, not the pane's.
        popup.grab(Grab::Move, (300.0, 10.0));
        popup.drag((200.0, 10.0));
        assert_eq!(popup.release(), Some(Released::Moved));
        let (x, _) = popup.0.moved_rx.try_recv().unwrap();
        assert!((x * 1920.0 - f64::from(before.x - 100 + 230)).abs() < 1e-6);

        assert_eq!(slid(&popup, -361), SlideOutcome::Left);
        assert_eq!(fake.frame(), Rect::new(before.x - 100, before.y, 460, 600));
        // The list's edge is still the held one until the next opening.
        assert!(fake.spot.borrow().as_ref().unwrap().hold_right);
    }

    #[test]
    fn a_slide_to_the_right_keeps_the_left_edge() {
        let (popup, fake) = popup((460, 600));
        popup.on_press(press((100, 200)));
        popup.place(&cursor(), Some((100, 200)));
        let before = fake.frame();
        assert_eq!(slid(&popup, 411), SlideOutcome::Right);
        assert_eq!(
            fake.frame(),
            Rect {
                width: 871,
                ..before
            }
        );
        assert_eq!(popup.pane_room(), Some(1920 - 116 - 871));
        assert!(!fake.spot.borrow().as_ref().unwrap().hold_right);
        // GTK already widened the surface for the wider pane.
        fake.size.set((911, 600));
        assert_eq!(slid(&popup, 40), SlideOutcome::Right);
        assert_eq!(fake.frame().width, 911);
        assert_eq!(slid(&popup, -451), SlideOutcome::Right);
        assert_eq!(fake.frame(), before);
    }
}
