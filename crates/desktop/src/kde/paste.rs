//! The paste key on KDE (ADR-024, §5.8): KWin's fake input, on a Wayland connection and a thread of its own.

use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, delegate_noop};
use wayland_protocols_plasma::fake_input::client::org_kde_kwin_fake_input::OrgKdeKwinFakeInput;
use wayland_protocols_plasma::keystate::client::org_kde_kwin_keystate::{
    self as keystate, OrgKdeKwinKeystate,
};

use crate::popup::Combo;

// Linux input codes, not keysyms: the layout does not matter (§5.8).
const KEY_LEFTCTRL: u32 = 29;
const KEY_LEFTSHIFT: u32 = 42;
const KEY_V: u32 = 47;
const KEY_INSERT: u32 = 110;

/// How long the user may hold a modifier before the paste is given up (§11.3), and how often KWin is asked.
const MODIFIERS_LIMIT: Duration = Duration::from_secs(1);
const MODIFIERS_STEP: Duration = Duration::from_millis(10);

/// Every press, then every release in reverse: a key left down would stay down for the whole session.
fn key_events(combo: Combo) -> Vec<(u32, bool)> {
    let keys: &[u32] = match combo {
        Combo::ShiftInsert => &[KEY_LEFTSHIFT, KEY_INSERT],
        Combo::CtrlShiftInsert => &[KEY_LEFTCTRL, KEY_LEFTSHIFT, KEY_INSERT],
        Combo::CtrlV => &[KEY_LEFTCTRL, KEY_V],
        Combo::CtrlShiftV => &[KEY_LEFTCTRL, KEY_LEFTSHIFT, KEY_V],
        Combo::None => &[],
    };
    let presses = keys.iter().map(|key| (*key, true));
    presses
        .chain(keys.iter().rev().map(|key| (*key, false)))
        .collect()
}

/// Why no key was sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendError {
    /// KWin does not offer fake input to this program (§15 item 25).
    NotOffered,
    Connection,
    ModifiersHeld,
    /// Another window has the focus by now.
    FocusMoved,
}

#[derive(Default)]
struct State {
    /// The user's Alt, Ctrl, Shift, Super or AltGr that are down, one bit each.
    held: u8,
}

impl State {
    fn key_state(&mut self, key: u32, state: u32) {
        let modifiers = [
            keystate::Key::Alt,
            keystate::Key::Control,
            keystate::Key::Shift,
            keystate::Key::Meta,
            keystate::Key::Altgr,
        ];
        let Some(bit) = modifiers.iter().position(|m| u32::from(*m) == key) else {
            return;
        };
        if state == u32::from(keystate::State::Pressed) {
            self.held |= 1 << bit;
        } else {
            self.held &= !(1 << bit);
        }
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
delegate_noop!(State: ignore OrgKdeKwinFakeInput);

impl Dispatch<OrgKdeKwinKeystate, ()> for State {
    fn event(
        state: &mut Self,
        _: &OrgKdeKwinKeystate,
        event: keystate::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let keystate::Event::StateChanged { key, state: now } = event {
            state.key_state(key, now);
        }
    }
}

struct Device {
    queue: EventQueue<State>,
    state: State,
    input: OrgKdeKwinFakeInput,
    /// The modifiers came with version 5.
    keys: Option<OrgKdeKwinKeystate>,
}

impl Device {
    fn connect() -> Result<Self, SendError> {
        let connection = Connection::connect_to_env().map_err(|_| SendError::Connection)?;
        let (globals, queue) =
            registry_queue_init::<State>(&connection).map_err(|_| SendError::Connection)?;
        // `keyboard_key` came with version 4.
        let input: OrgKdeKwinFakeInput = globals
            .bind(&queue.handle(), 4..=5, ())
            .map_err(|_| SendError::NotOffered)?;
        input.authenticate("Coppy".into(), "Paste the selected item".into());
        let keys = globals.bind(&queue.handle(), 5..=5, ()).ok();
        if keys.is_none() {
            tracing::warn!("kde paste: KWin does not tell which modifiers are held");
        }
        Ok(Self {
            queue,
            state: State::default(),
            input,
            keys,
        })
    }

    /// Reads what KWin sent since the last paste, too.
    fn sync(&mut self) -> Result<(), SendError> {
        self.queue
            .roundtrip(&mut self.state)
            .map(|_| ())
            .map_err(|_| SendError::Connection)
    }

    /// KWin ignores a release of a key this device did not press, so the user's own modifiers would join
    /// the combo (C-113).
    fn wait_for_modifiers(&mut self) -> Result<(), SendError> {
        let Some(keys) = self.keys.clone() else {
            return Ok(());
        };
        let started = Instant::now();
        loop {
            keys.fetchStates();
            self.sync()?;
            if self.state.held == 0 {
                return Ok(());
            }
            if started.elapsed() >= MODIFIERS_LIMIT {
                return Err(SendError::ModifiersHeld);
            }
            thread::sleep(MODIFIERS_STEP);
        }
    }

    fn send(&mut self, combo: Combo) -> Result<(), SendError> {
        for (key, pressed) in key_events(combo) {
            self.input.keyboard_key(key, u32::from(pressed));
        }
        self.sync()
    }
}

/// KWin decides what a client may bind when it connects, and learns of an installed `.desktop` file with
/// a delay: without a device each paste connects again. A dropped connection releases its keys.
fn serve(requests: &mpsc::Receiver<Request>) {
    let mut device: Option<Device> = None;
    while let Ok(Request {
        combo,
        focused,
        reply,
    }) = requests.recv()
    {
        let alive = device
            .take()
            .and_then(|mut old| old.sync().is_ok().then_some(old));
        let result = alive
            .map_or_else(Device::connect, Ok)
            .and_then(|mut ready| {
                let done = ready.wait_for_modifiers().and_then(|()| {
                    if focused() {
                        ready.send(combo)
                    } else {
                        Err(SendError::FocusMoved)
                    }
                });
                if done != Err(SendError::Connection) {
                    device = Some(ready);
                }
                done
            });
        let _ = reply.try_send(result);
    }
}

struct Request {
    combo: Combo,
    /// The target still has the focus. Asked on the paste thread right before the key: another paste may
    /// have waited there for a second.
    focused: Box<dyn Fn() -> bool + Send>,
    reply: async_channel::Sender<Result<(), SendError>>,
}

/// Starts its thread at the first paste: a fake device gives the session's seat a keyboard, a pointer and
/// a touch screen, which a session without a paste never needs.
#[derive(Clone, Default)]
pub struct FakeInput(Arc<Mutex<Option<mpsc::Sender<Request>>>>);

impl FakeInput {
    /// Sends `combo` once Alt, Ctrl, Shift and Super are up, at most 1 s later (§11.3), if `focused`
    /// still holds then.
    pub async fn send(
        &self,
        combo: Combo,
        focused: impl Fn() -> bool + Send + 'static,
    ) -> Result<(), SendError> {
        let (reply, answer) = async_channel::bounded(1);
        self.request(Request {
            combo,
            focused: Box::new(focused),
            reply,
        })?;
        answer.recv().await.unwrap_or(Err(SendError::Connection))
    }

    fn request(&self, request: Request) -> Result<(), SendError> {
        let mut thread = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if thread.is_none() {
            let (sender, requests) = mpsc::channel();
            thread::Builder::new()
                .name("coppy-paste".into())
                .spawn(move || serve(&requests))
                .map_err(|_| SendError::Connection)?;
            *thread = Some(sender);
        }
        thread
            .as_ref()
            .and_then(|sender| sender.send(request).ok())
            .ok_or(SendError::Connection)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_combo_is_pressed_in_order_and_released_in_reverse() {
        assert_eq!(
            key_events(Combo::ShiftInsert),
            [(42, true), (110, true), (110, false), (42, false)]
        );
        assert_eq!(
            key_events(Combo::CtrlShiftInsert),
            [
                (29, true),
                (42, true),
                (110, true),
                (110, false),
                (42, false),
                (29, false)
            ]
        );
        assert_eq!(
            key_events(Combo::CtrlV),
            [(29, true), (47, true), (47, false), (29, false)]
        );
        assert_eq!(
            key_events(Combo::CtrlShiftV),
            [
                (29, true),
                (42, true),
                (47, true),
                (47, false),
                (42, false),
                (29, false)
            ]
        );
        assert!(key_events(Combo::None).is_empty());
    }

    #[test]
    fn only_a_pressed_modifier_holds_the_paste_back() {
        let mut state = State::default();
        // Caps lock pressed, Shift and Ctrl up.
        for (key, now) in [(0, 3), (5, 0), (4, 0)] {
            state.key_state(key, now);
        }
        assert_eq!(state.held, 0);
        state.key_state(5, 3);
        state.key_state(3, 3);
        state.key_state(5, 0);
        assert_ne!(state.held, 0, "Alt is still down");
        state.key_state(3, 0);
        assert_eq!(state.held, 0);
    }
}
