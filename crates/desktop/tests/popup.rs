//! `coppy-desktop` popup integration tests against a fake `GnomeBridge1` on the private bus
//! (TASK-2.2.3). The fake is a test double under `tests/`, not a CONSTITUTION §11 mock.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use coppy_desktop::gnome::popup::GnomePopup;
use coppy_desktop::gnome::{self, BRIDGE_OBJECT_PATH};
use coppy_desktop::popup::{
    Combo, FocusToken, PasteOutcome, PopupBackend, PopupPosition, PresentOutcome, PresentRequest,
    SlideOutcome, Target, deliver_paste,
};
use futures_lite::StreamExt;
use futures_lite::future;
use zbus::interface;

static BUS_LOCK: Mutex<()> = Mutex::new(());

/// Take the bus for one test; a double dropped by the previous test may still own its names until
/// the bus daemon processes the disconnect, so wait for both names to be free first.
fn bus_lock() -> MutexGuard<'static, ()> {
    let guard = BUS_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    zbus::block_on(async {
        let connection = zbus::Connection::session().await.unwrap();
        let dbus = zbus::fdo::DBusProxy::new(&connection).await.unwrap();
        // A NoReply handler keeps the previous test's connection (and names) alive until it
        // finishes; wait past that, not just past the daemon's disconnect processing.
        for _ in 0..500 {
            let mut taken = false;
            for name in [gnome::BRIDGE_BUS_NAME, gnome::SHELL_BUS_NAME] {
                taken |= dbus.name_has_owner(name.try_into().unwrap()).await.unwrap();
            }
            if !taken {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("a previous test's double still owns the bridge or Shell name after 5 s");
    });
    guard
}

/// Rejects every session bus that is not the private one `dbus-run-session` starts.
fn assert_private_bus() {
    let address = std::env::var("DBUS_SESSION_BUS_ADDRESS")
        .expect("DBUS_SESSION_BUS_ADDRESS is unset — run under dbus-run-session");
    let parent = zbus::block_on(async {
        let connection = zbus::Connection::session()
            .await
            .expect("connect to the session bus to check who runs it");
        let dbus = zbus::fdo::DBusProxy::new(&connection)
            .await
            .expect("the session bus must answer org.freedesktop.DBus");
        let daemon = dbus
            .get_connection_unix_process_id("org.freedesktop.DBus".try_into().expect("static name"))
            .await
            .expect("the bus must name the process serving org.freedesktop.DBus");
        let ppid = ppid_of(daemon).expect("read /proc/<pid>/stat of the bus daemon");
        comm_of(ppid).expect("read /proc/<ppid>/comm of the bus daemon's parent")
    });
    assert_eq!(
        parent, "dbus-run-sessio",
        "DBUS_SESSION_BUS_ADDRESS={address} is not the private bus `dbus-run-session` starts \
         (its daemon's parent is {parent:?}) — run the tests under dbus-run-session"
    );
}

fn ppid_of(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let after_comm = stat.rsplit_once(')')?.1;
    after_comm.split_whitespace().nth(1)?.parse().ok()
}

fn comm_of(pid: u32) -> Option<String> {
    Some(
        std::fs::read_to_string(format!("/proc/{pid}/comm"))
            .ok()?
            .trim()
            .to_string(),
    )
}

#[derive(zbus::DBusError, Debug)]
#[zbus(prefix = "io.github.smlblr.Coppy.Error")]
enum BridgeError {
    InvalidArgument(String),
    AccessDenied(String),
}

#[derive(Clone, PartialEq, Eq)]
enum Behavior {
    Answer(&'static str),
    InvalidArgument,
    AccessDenied,
    /// Answer `"ok"` after this delay — lets a test prove `present` is awaitable concurrently.
    Delay(Duration),
    /// Never reply within the caller's bound.
    NoReply,
}

struct FakeState {
    present: Behavior,
    paste: Behavior,
    slide: Behavior,
    terminal_answer: bool,
    present_calls: Vec<HashMap<String, String>>,
    paste_calls: Vec<(u32, String)>,
    slide_calls: Vec<i32>,
    terminal_calls: Vec<u32>,
    panel: Behavior,
    panel_calls: Vec<HashMap<String, String>>,
}

impl FakeState {
    fn new(present: Behavior, paste: Behavior) -> Self {
        Self {
            present,
            paste,
            slide: Behavior::Answer("right"),
            terminal_answer: false,
            present_calls: Vec::new(),
            paste_calls: Vec::new(),
            slide_calls: Vec::new(),
            terminal_calls: Vec::new(),
            panel: Behavior::Answer("ok"),
            panel_calls: Vec::new(),
        }
    }
}

#[derive(Clone)]
struct FakeBridge {
    state: Arc<Mutex<FakeState>>,
}

/// `"<signature>:<value>"`, so a test can assert both the contract's type and the value sent.
fn recorded(value: &zbus::zvariant::OwnedValue) -> String {
    let signature = value.value_signature().to_string();
    let shown = match signature.as_str() {
        "s" => value.downcast_ref::<&str>().map(str::to_owned),
        "i" => value.downcast_ref::<i32>().map(|v| v.to_string()),
        "d" => value.downcast_ref::<f64>().map(|v| v.to_string()),
        _ => Ok("?".to_owned()),
    }
    .unwrap_or_else(|_| "?".to_owned());
    format!("{signature}:{shown}")
}

async fn answer(behavior: &Behavior) -> Result<String, BridgeError> {
    match behavior {
        Behavior::Answer(result) => Ok((*result).to_string()),
        Behavior::InvalidArgument => Err(BridgeError::InvalidArgument("bad".into())),
        Behavior::AccessDenied => Err(BridgeError::AccessDenied("no".into())),
        Behavior::Delay(delay) => {
            async_io::Timer::after(*delay).await;
            Ok("ok".into())
        }
        Behavior::NoReply => {
            // Long enough to outlive the caller's 2 s bound; short enough that the handler's
            // future does not keep this connection (and its names) alive past the next test.
            async_io::Timer::after(Duration::from_secs(3)).await;
            Ok("late".into())
        }
    }
}

#[interface(name = "io.github.smlblr.Coppy.GnomeBridge1")]
impl FakeBridge {
    #[zbus(property)]
    fn protocol_version(&self) -> u32 {
        1
    }

    #[zbus(property)]
    fn shell_version(&self) -> &str {
        "50.1"
    }

    async fn present_popup(
        &self,
        request: HashMap<String, zbus::zvariant::OwnedValue>,
    ) -> Result<String, BridgeError> {
        let behavior = {
            let mut state = self.state.lock().unwrap();
            let record = request
                .iter()
                .map(|(key, value)| (key.clone(), recorded(value)))
                .collect();
            state.present_calls.push(record);
            state.present.clone()
        };
        answer(&behavior).await
    }

    async fn return_focus_and_paste(
        &self,
        focus_token: u32,
        key_combo: String,
    ) -> Result<String, BridgeError> {
        let behavior = {
            let mut state = self.state.lock().unwrap();
            state.paste_calls.push((focus_token, key_combo));
            state.paste.clone()
        };
        answer(&behavior).await
    }

    async fn target_is_terminal(&self, focus_token: u32) -> Result<bool, BridgeError> {
        let answer = {
            let mut state = self.state.lock().unwrap();
            state.terminal_calls.push(focus_token);
            state.terminal_answer
        };
        Ok(answer)
    }

    async fn slide_popup(&self, extra_width: i32) -> Result<String, BridgeError> {
        let behavior = {
            let mut state = self.state.lock().unwrap();
            state.slide_calls.push(extra_width);
            state.slide.clone()
        };
        answer(&behavior).await
    }

    async fn set_panel_icon(
        &self,
        state: HashMap<String, zbus::zvariant::OwnedValue>,
    ) -> Result<(), BridgeError> {
        let behavior = {
            let mut fake = self.state.lock().unwrap();
            let record = state
                .iter()
                .map(|(key, value)| (key.clone(), recorded(value)))
                .collect();
            fake.panel_calls.push(record);
            fake.panel.clone()
        };
        answer(&behavior).await.map(|_| ())
    }
}

async fn fake_bridge(
    state: Arc<Mutex<FakeState>>,
) -> (zbus::Connection, zbus::names::UniqueName<'static>) {
    let connection = zbus::Connection::session().await.unwrap();
    connection
        .object_server()
        .at(BRIDGE_OBJECT_PATH, FakeBridge { state })
        .await
        .unwrap();
    for name in [gnome::SHELL_BUS_NAME, gnome::BRIDGE_BUS_NAME] {
        connection
            .request_name_with_flags(name, zbus::fdo::RequestNameFlags::DoNotQueue.into())
            .await
            .unwrap();
    }
    let unique = connection.unique_name().unwrap().to_owned();
    (connection, unique.into())
}

async fn emit_shortcut(
    conn: &zbus::Connection,
    token: u32,
    pointer_x: i32,
    pointer_y: i32,
    app_id: &str,
    wm_class: &str,
) {
    let body = (
        token,
        pointer_x,
        pointer_y,
        app_id.to_string(),
        wm_class.to_string(),
    );
    conn.emit_signal(
        None::<&str>,
        BRIDGE_OBJECT_PATH,
        "io.github.smlblr.Coppy.GnomeBridge1",
        "ShortcutActivated",
        &body,
    )
    .await
    .unwrap();
}

async fn emit_panel_icon(conn: &zbus::Connection, token: u32, x: i32, y: i32) {
    conn.emit_signal(
        None::<&str>,
        BRIDGE_OBJECT_PATH,
        "io.github.smlblr.Coppy.GnomeBridge1",
        "PanelIconActivated",
        &(
            token,
            x,
            y,
            "org.gnome.TextEditor".to_string(),
            "org.gnome.TextEditor".to_string(),
        ),
    )
    .await
    .unwrap();
}

async fn emit_panel_menu(conn: &zbus::Connection, action: &str) {
    conn.emit_signal(
        None::<&str>,
        BRIDGE_OBJECT_PATH,
        "io.github.smlblr.Coppy.GnomeBridge1",
        "PanelMenuActivated",
        &(action.to_string(),),
    )
    .await
    .unwrap();
}

async fn emit_moved(conn: &zbus::Connection, rel_x: f64, rel_y: f64) {
    let body = (rel_x, rel_y);
    conn.emit_signal(
        None::<&str>,
        BRIDGE_OBJECT_PATH,
        "io.github.smlblr.Coppy.GnomeBridge1",
        "PopupMoved",
        &body,
    )
    .await
    .unwrap();
}

/// Drives the stream for a moment so its lazy subscription completes before an emit; a stream
/// advances only while it is polled, so a bare sleep here would leave the match unregistered.
async fn prime<T, F: std::future::Future<Output = Option<T>>>(
    mut waiting: std::pin::Pin<&mut F>,
) -> Option<T> {
    future::or(waiting.as_mut(), async {
        async_io::Timer::after(Duration::from_millis(300)).await;
        None
    })
    .await
}

async fn next_event<S: futures_lite::Stream>(
    events: &mut std::pin::Pin<Box<S>>,
) -> Option<S::Item> {
    future::or(async { events.next().await }, async {
        async_io::Timer::after(Duration::from_secs(2)).await;
        None
    })
    .await
}

#[test]
fn shortcut_event_carries_token_pointer_identity_and_terminal_answer() {
    assert_private_bus();
    let _guard = bus_lock();

    let state = Arc::new(Mutex::new(FakeState::new(
        Behavior::Answer("ok"),
        Behavior::Answer("pasted"),
    )));
    state.lock().unwrap().terminal_answer = true;

    zbus::block_on(async {
        let (server, trusted) = fake_bridge(Arc::clone(&state)).await;
        let client = zbus::Connection::session().await.unwrap();
        let backend = GnomePopup::new(client, trusted);
        let mut events = Box::pin(backend.shortcut_events());

        let mut waiting = Box::pin(events.next());
        assert!(
            prime(waiting.as_mut()).await.is_none(),
            "no event before the emit"
        );
        emit_shortcut(
            &server,
            7,
            120,
            300,
            "org.gnome.TextEditor",
            "org.gnome.TextEditor",
        )
        .await;
        let event = future::or(waiting, async {
            async_io::Timer::after(Duration::from_secs(2)).await;
            None
        })
        .await
        .expect("one ShortcutEvent");

        assert_eq!(event.target.token, FocusToken(7));
        assert_eq!(event.pointer, (120, 300));
        assert_eq!(event.target.app_id, "org.gnome.TextEditor");
        assert_eq!(event.target.wm_class, "org.gnome.TextEditor");
        assert!(event.target.is_terminal, "the fake answered true");
        assert_eq!(
            state.lock().unwrap().terminal_calls,
            vec![7],
            "asked exactly this token"
        );
        drop(server);
    });
}

#[test]
fn repeated_token_keeps_the_stored_terminal_answer_and_asks_once() {
    assert_private_bus();
    let _guard = bus_lock();

    let state = Arc::new(Mutex::new(FakeState::new(
        Behavior::Answer("ok"),
        Behavior::Answer("pasted"),
    )));
    state.lock().unwrap().terminal_answer = true;

    zbus::block_on(async {
        let (server, trusted) = fake_bridge(Arc::clone(&state)).await;
        let client = zbus::Connection::session().await.unwrap();
        let backend = GnomePopup::new(client, trusted);
        let mut events = Box::pin(backend.shortcut_events());

        let mut waiting = Box::pin(events.next());
        assert!(
            prime(waiting.as_mut()).await.is_none(),
            "no event before the emit"
        );
        emit_shortcut(&server, 7, 0, 0, "app", "app").await;
        let first = future::or(waiting, async {
            async_io::Timer::after(Duration::from_secs(2)).await;
            None
        })
        .await
        .expect("first event");
        assert!(first.target.is_terminal);

        // The popup-focused press re-sends the stored token (§5.10); the app must keep the answer.
        emit_shortcut(&server, 7, 0, 0, "app", "app").await;
        let second = next_event(&mut events).await.expect("second event");
        assert!(second.target.is_terminal, "stored answer kept");
        assert_eq!(
            state.lock().unwrap().terminal_calls,
            vec![7],
            "exactly one TargetIsTerminal call"
        );
        drop(server);
    });
}

#[test]
fn token_zero_never_asks_target_is_terminal() {
    assert_private_bus();
    let _guard = bus_lock();

    let state = Arc::new(Mutex::new(FakeState::new(
        Behavior::Answer("ok"),
        Behavior::Answer("pasted"),
    )));
    state.lock().unwrap().terminal_answer = true;

    zbus::block_on(async {
        let (server, trusted) = fake_bridge(Arc::clone(&state)).await;
        let client = zbus::Connection::session().await.unwrap();
        let backend = GnomePopup::new(client, trusted);
        let mut events = Box::pin(backend.shortcut_events());

        let mut waiting = Box::pin(events.next());
        assert!(
            prime(waiting.as_mut()).await.is_none(),
            "no event before the emit"
        );
        emit_shortcut(&server, 0, 0, 0, "", "").await;
        let event = future::or(waiting, async {
            async_io::Timer::after(Duration::from_secs(2)).await;
            None
        })
        .await
        .expect("token-0 event");

        assert_eq!(event.target.token, FocusToken(0));
        assert!(!event.target.is_terminal, "0 is never a terminal");
        assert!(
            state.lock().unwrap().terminal_calls.is_empty(),
            "no call for token 0"
        );
        drop(server);
    });
}

#[test]
fn signal_from_an_impostor_connection_is_ignored() {
    assert_private_bus();
    let _guard = bus_lock();

    let state = Arc::new(Mutex::new(FakeState::new(
        Behavior::Answer("ok"),
        Behavior::Answer("pasted"),
    )));
    zbus::block_on(async {
        let (server, trusted) = fake_bridge(Arc::clone(&state)).await;
        let client = zbus::Connection::session().await.unwrap();
        let impostor = zbus::Connection::session().await.unwrap();
        let backend = GnomePopup::new(client, trusted);
        let mut events = Box::pin(backend.shortcut_events());

        let mut waiting = Box::pin(events.next());
        assert!(
            prime(waiting.as_mut()).await.is_none(),
            "no event before the emit"
        );
        emit_shortcut(&impostor, 9, 1, 1, "attacker", "attacker").await;
        let none = future::or(waiting, async {
            async_io::Timer::after(Duration::from_millis(500)).await;
            None
        })
        .await;
        assert!(none.is_none(), "the impostor's signal must not appear");

        // Positive control: the same stream still delivers the trusted bridge's signal.
        emit_shortcut(
            &server,
            10,
            1,
            1,
            "org.gnome.TextEditor",
            "org.gnome.TextEditor",
        )
        .await;
        let event = next_event(&mut events).await.expect("trusted signal");
        assert_eq!(event.target.token, FocusToken(10));
        drop(server);
    });
}

#[test]
fn present_maps_every_result_string_and_error_to_an_outcome() {
    assert_private_bus();
    let _guard = bus_lock();

    let cases: [(&str, Behavior, PresentOutcome); 7] = [
        ("ok", Behavior::Answer("ok"), PresentOutcome::Placed),
        (
            "no-window",
            Behavior::Answer("no-window"),
            PresentOutcome::NoWindow,
        ),
        (
            "degraded",
            Behavior::Answer("degraded"),
            PresentOutcome::Degraded,
        ),
        ("bogus", Behavior::Answer("bogus"), PresentOutcome::Failed),
        (
            "InvalidArgument",
            Behavior::InvalidArgument,
            PresentOutcome::Failed,
        ),
        (
            "AccessDenied",
            Behavior::AccessDenied,
            PresentOutcome::Failed,
        ),
        ("no reply", Behavior::NoReply, PresentOutcome::Failed),
    ];

    let state = Arc::new(Mutex::new(FakeState::new(
        Behavior::Answer("ok"),
        Behavior::Answer("pasted"),
    )));
    zbus::block_on(async {
        let (server, trusted) = fake_bridge(Arc::clone(&state)).await;
        let client = zbus::Connection::session().await.unwrap();
        let backend = GnomePopup::new(client, trusted);
        let request = PresentRequest {
            position: PopupPosition::Cursor,
            anchor: (0, 0),
            screen: 0,
            rel: (0.5, 0.8),
        };

        for (label, behavior, expected) in cases {
            state.lock().unwrap().present = behavior;
            let outcome = backend.present(&request).await;
            assert_eq!(outcome, expected, "case {label}");
        }

        assert_eq!(state.lock().unwrap().present_calls.len(), 7);
        drop(server);
    });
}

#[test]
fn present_sends_each_mode_and_value_with_the_contract_types() {
    assert_private_bus();
    let _guard = bus_lock();

    let state = Arc::new(Mutex::new(FakeState::new(
        Behavior::Answer("ok"),
        Behavior::Answer("pasted"),
    )));
    zbus::block_on(async {
        let (server, trusted) = fake_bridge(Arc::clone(&state)).await;
        let client = zbus::Connection::session().await.unwrap();
        let backend = GnomePopup::new(client, trusted);
        let modes = [
            (PopupPosition::Cursor, "cursor"),
            (PopupPosition::PanelIcon, "panel-icon"),
            (PopupPosition::Window, "window"),
            (PopupPosition::Center, "center"),
            (PopupPosition::LastPosition, "last-position"),
        ];
        for (position, _) in modes {
            let request = PresentRequest {
                position,
                anchor: (11, -22),
                screen: 3,
                rel: (0.25, 0.75),
            };
            assert_eq!(backend.present(&request).await, PresentOutcome::Placed);
        }

        let calls = state.lock().unwrap().present_calls.clone();
        assert_eq!(calls.len(), modes.len());
        for (call, (_, wire)) in calls.iter().zip(modes) {
            let get = |key: &str| call.get(key).cloned().unwrap_or_default();
            assert_eq!(get("mode"), format!("s:{wire}"));
            assert_eq!(get("anchor_x"), "i:11");
            assert_eq!(get("anchor_y"), "i:-22");
            assert_eq!(get("screen"), "i:3");
            assert_eq!(get("rel_x"), "d:0.25");
            assert_eq!(get("rel_y"), "d:0.75");
        }
        drop(server);
    });
}

#[test]
fn present_refuses_invalid_values_before_sending() {
    assert_private_bus();
    let _guard = bus_lock();

    let state = Arc::new(Mutex::new(FakeState::new(
        Behavior::Answer("ok"),
        Behavior::Answer("pasted"),
    )));
    zbus::block_on(async {
        let (server, trusted) = fake_bridge(Arc::clone(&state)).await;
        let client = zbus::Connection::session().await.unwrap();
        let backend = GnomePopup::new(client, trusted);

        let bad_rel = PresentRequest {
            position: PopupPosition::Center,
            anchor: (0, 0),
            screen: 0,
            rel: (f64::NAN, 0.8),
        };
        assert_eq!(backend.present(&bad_rel).await, PresentOutcome::Failed);
        let bad_screen = PresentRequest {
            position: PopupPosition::Center,
            anchor: (0, 0),
            screen: u32::MAX,
            rel: (0.5, 0.8),
        };
        assert_eq!(backend.present(&bad_screen).await, PresentOutcome::Failed);
        assert!(
            state.lock().unwrap().present_calls.is_empty(),
            "nothing may reach the bridge when the request is invalid"
        );
        drop(server);
    });
}

#[test]
fn present_can_be_polled_concurrently_with_other_work() {
    assert_private_bus();
    let _guard = bus_lock();

    let state = Arc::new(Mutex::new(FakeState::new(
        Behavior::Delay(Duration::from_millis(300)),
        Behavior::Answer("pasted"),
    )));
    zbus::block_on(async {
        let (server, trusted) = fake_bridge(Arc::clone(&state)).await;
        let client = zbus::Connection::session().await.unwrap();
        let backend = GnomePopup::new(client, trusted);
        let request = PresentRequest {
            position: PopupPosition::Cursor,
            anchor: (0, 0),
            screen: 0,
            rel: (0.5, 0.8),
        };

        // TASK-2.3.2's shape: the window is shown while the present future is in flight, so the
        // other work must finish well before the bridge's 300 ms answer.
        let start = std::time::Instant::now();
        let present = async {
            let outcome = backend.present(&request).await;
            (outcome, start.elapsed())
        };
        let other_work = async {
            async_io::Timer::after(Duration::from_millis(50)).await;
            start.elapsed()
        };
        let ((outcome, present_done), other_done) = future::zip(present, other_work).await;
        assert_eq!(outcome, PresentOutcome::Placed);
        assert!(
            other_done < Duration::from_millis(200),
            "other work waited: {other_done:?}"
        );
        assert!(other_done < present_done, "present blocked the other work");
        drop(server);
    });
}

#[test]
fn paste_sends_the_wire_combo_and_maps_every_answer() {
    assert_private_bus();
    let _guard = bus_lock();

    let cases: [(&str, Behavior, PasteOutcome); 7] = [
        ("pasted", Behavior::Answer("pasted"), PasteOutcome::Pasted),
        (
            "focused",
            Behavior::Answer("focused"),
            PasteOutcome::Focused,
        ),
        (
            "no-target",
            Behavior::Answer("no-target"),
            PasteOutcome::NoTarget,
        ),
        (
            "timeout",
            Behavior::Answer("timeout"),
            PasteOutcome::Timeout,
        ),
        ("bogus", Behavior::Answer("bogus"), PasteOutcome::Failed),
        ("error", Behavior::InvalidArgument, PasteOutcome::Failed),
        ("no reply", Behavior::NoReply, PasteOutcome::Failed),
    ];

    let state = Arc::new(Mutex::new(FakeState::new(
        Behavior::Answer("ok"),
        Behavior::Answer("pasted"),
    )));
    zbus::block_on(async {
        let (server, trusted) = fake_bridge(Arc::clone(&state)).await;
        let client = zbus::Connection::session().await.unwrap();
        let backend = GnomePopup::new(client, trusted);
        let target = Target {
            token: FocusToken(12),
            app_id: "org.gnome.Ptyxis".into(),
            wm_class: "org.gnome.Ptyxis".into(),
            is_terminal: true,
        };

        for (label, behavior, expected) in cases {
            state.lock().unwrap().paste = behavior;
            let outcome = backend.paste(&target, Combo::CtrlShiftInsert).await;
            assert_eq!(outcome, expected, "case {label}");
            // The delivery decision §5.8 makes from the outcome.
            match expected {
                PasteOutcome::Pasted => assert_eq!(
                    deliver_paste(outcome),
                    coppy_desktop::popup::PasteDelivery::Delivered
                ),
                _ => assert_eq!(
                    deliver_paste(outcome),
                    coppy_desktop::popup::PasteDelivery::NotifyFailed,
                    "case {label}"
                ),
            }
        }

        let calls = state.lock().unwrap().paste_calls.clone();
        assert_eq!(calls.len(), 7);
        assert!(
            calls
                .iter()
                .all(|(token, wire)| *token == 12 && wire == "ctrl-shift-insert"),
            "{calls:?}"
        );
        drop(server);
    });
}

#[test]
fn boundary_violations_are_dropped_with_a_safe_warn_line() {
    assert_private_bus();
    let _guard = bus_lock();

    let buffer = Buffer::default();
    let _ = tracing_subscriber::fmt()
        .with_writer(buffer.clone())
        .try_init();
    tracing::callsite::rebuild_interest_cache();

    let read_log = || String::from_utf8_lossy(&buffer.0.lock().unwrap()).to_string();
    let warned = |field: &str| {
        read_log()
            .lines()
            .any(|line| line.contains("bridge value rejected") && line.contains(field))
    };

    let state = Arc::new(Mutex::new(FakeState::new(
        Behavior::Answer("ok"),
        Behavior::Answer("pasted"),
    )));
    zbus::block_on(async {
        let (server, trusted) = fake_bridge(Arc::clone(&state)).await;
        let client = zbus::Connection::session().await.unwrap();
        let backend = GnomePopup::new(client, trusted);
        let mut events = Box::pin(backend.shortcut_events());
        let mut moved = Box::pin(backend.moved_events());

        let mut waiting = Box::pin(events.next());
        let mut waiting_moved = Box::pin(moved.next());
        async_io::Timer::after(Duration::from_millis(300)).await;

        // A stream advances only while it is polled, so every retry below polls it while
        // waiting: the subscription completes on the first repoll, and any message that
        // (wrongly) becomes an event fails the assert instead of hiding.
        let long_id = format!("SECRET{}", "x".repeat(250));
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !warned("app_id") {
            assert!(
                std::time::Instant::now() < deadline,
                "subscription never became live: {}",
                read_log()
            );
            emit_shortcut(&server, 1, 0, 0, &long_id, "ok").await;
            let event = future::or(waiting.as_mut(), async {
                async_io::Timer::after(Duration::from_millis(200)).await;
                None
            })
            .await;
            assert!(event.is_none(), "a violating signal surfaced: {event:?}");
        }
        emit_shortcut(&server, 2, 0, 0, "ok", "bad\nSECRETWM").await;
        while !warned("wm_class") {
            assert!(
                std::time::Instant::now() < deadline,
                "wm_class never warned: {}",
                read_log()
            );
            emit_shortcut(&server, 2, 0, 0, "ok", "bad\nSECRETWM").await;
            let event = future::or(waiting.as_mut(), async {
                async_io::Timer::after(Duration::from_millis(200)).await;
                None
            })
            .await;
            assert!(event.is_none(), "a violating signal surfaced: {event:?}");
        }
        while !warned("pointer_x") {
            assert!(
                std::time::Instant::now() < deadline,
                "pointer_x never warned: {}",
                read_log()
            );
            emit_shortcut(&server, 3, 40_000, 0, "ok", "ok").await;
            let event = future::or(waiting.as_mut(), async {
                async_io::Timer::after(Duration::from_millis(200)).await;
                None
            })
            .await;
            assert!(event.is_none(), "a violating signal surfaced: {event:?}");
        }
        while !warned("rel_x") {
            assert!(
                std::time::Instant::now() < deadline,
                "rel_x never warned: {}",
                read_log()
            );
            emit_moved(&server, 1.5, 0.2).await;
            let event = future::or(waiting_moved.as_mut(), async {
                async_io::Timer::after(Duration::from_millis(200)).await;
                None
            })
            .await;
            assert!(
                event.is_none(),
                "a violating PopupMoved surfaced: {event:?}"
            );
        }
        while !warned("rel_y") {
            assert!(
                std::time::Instant::now() < deadline,
                "rel_y never warned: {}",
                read_log()
            );
            emit_moved(&server, 0.2, f64::NAN).await;
            let event = future::or(waiting_moved.as_mut(), async {
                async_io::Timer::after(Duration::from_millis(200)).await;
                None
            })
            .await;
            assert!(
                event.is_none(),
                "a violating PopupMoved surfaced: {event:?}"
            );
        }

        // A valid event after them still arrives: the stream did not end.
        emit_shortcut(&server, 4, 10, 20, "ok", "ok").await;
        let event = future::or(waiting, async {
            async_io::Timer::after(Duration::from_secs(2)).await;
            None
        })
        .await
        .expect("valid event after the violations");
        assert_eq!(event.target.token, FocusToken(4));

        let log = read_log();
        let warn_lines: Vec<&str> = log
            .lines()
            .filter(|line| line.contains("bridge value rejected"))
            .collect();
        assert!(!warn_lines.is_empty(), "the violations warned: {log}");
        for field in ["app_id", "wm_class", "pointer_x", "rel_x", "rel_y"] {
            assert!(
                warn_lines.iter().any(|line| line.contains(field)),
                "a warn line names {field}: {log}"
            );
        }
        for line in &warn_lines {
            for other in ["mime_type", "anchor_x", "anchor_y"] {
                assert!(!line.contains(other), "only violated fields warn: {line}");
            }
        }
        assert!(
            !log.contains("SECRET"),
            "no part of a value reaches the log: {log}"
        );
        drop(server);
    });
}

#[derive(Clone, Default)]
struct Buffer(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Buffer {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Buffer {
    type Writer = Buffer;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

#[test]
fn slide_outcomes_map_expected_bridge_answers() {
    assert_private_bus();
    let _guard = bus_lock();
    zbus::block_on(async {
        for (wire, expected) in [
            ("right", SlideOutcome::Right),
            ("left", SlideOutcome::Left),
            ("no-window", SlideOutcome::NoWindow),
            ("bogus", SlideOutcome::Failed),
        ] {
            let state = Arc::new(Mutex::new(FakeState::new(
                Behavior::Answer("ok"),
                Behavior::Answer("pasted"),
            )));
            state.lock().unwrap().slide = Behavior::Answer(wire);
            let (server, unique) = fake_bridge(state.clone()).await;
            let client = zbus::Connection::session().await.unwrap();
            let backend = GnomePopup::new(client, unique);
            let outcome = backend.slide(411).await;
            assert_eq!(outcome, expected, "wire={wire}");
            assert_eq!(state.lock().unwrap().slide_calls, vec![411]);
            drop(server);
        }
    });
}

#[test]
fn slide_errors_and_timeout_map_to_failed() {
    assert_private_bus();
    let _guard = bus_lock();
    zbus::block_on(async {
        for behavior in [
            Behavior::InvalidArgument,
            Behavior::AccessDenied,
            Behavior::NoReply,
        ] {
            let state = Arc::new(Mutex::new(FakeState::new(
                Behavior::Answer("ok"),
                Behavior::Answer("pasted"),
            )));
            state.lock().unwrap().slide = behavior;
            let (server, unique) = fake_bridge(state.clone()).await;
            let client = zbus::Connection::session().await.unwrap();
            let backend = GnomePopup::new(client, unique);
            let outcome = backend.slide(411).await;
            assert_eq!(outcome, SlideOutcome::Failed);
            drop(server);
        }
    });
}

/// TASK-3.2.4-R3: the panel button's left click arrives with a token, the button's anchor and
/// the focused window's identity; a signal from any other connection never does.
#[test]
fn panel_icon_events_carry_token_anchor_and_identity_from_the_trusted_sender_only() {
    assert_private_bus();
    let _guard = bus_lock();
    let state = Arc::new(Mutex::new(FakeState::new(
        Behavior::Answer("ok"),
        Behavior::Answer("pasted"),
    )));
    zbus::block_on(async {
        let (server, trusted) = fake_bridge(Arc::clone(&state)).await;
        let client = zbus::Connection::session().await.unwrap();
        let impostor = zbus::Connection::session().await.unwrap();
        let backend = GnomePopup::new(client, trusted);
        let mut events = Box::pin(backend.panel_icon_events());

        let mut waiting = Box::pin(events.next());
        assert!(prime(waiting.as_mut()).await.is_none());
        emit_panel_icon(&impostor, 9, 1, 1).await;
        let none = future::or(waiting, async {
            async_io::Timer::after(Duration::from_millis(500)).await;
            None
        })
        .await;
        assert!(none.is_none(), "the impostor's signal must not appear");

        emit_panel_icon(&server, 12, 1500, 32).await;
        let event = next_event(&mut events).await.expect("trusted signal");
        assert_eq!(event.target.token, FocusToken(12));
        assert_eq!(event.pointer, (1500, 32), "the button's anchor");
        assert_eq!(event.target.app_id, "org.gnome.TextEditor");
        assert_eq!(state.lock().unwrap().terminal_calls, vec![12]);
        drop(server);
    });
}

#[test]
fn panel_menu_events_map_the_four_actions_and_drop_the_rest() {
    assert_private_bus();
    let _guard = bus_lock();
    let state = Arc::new(Mutex::new(FakeState::new(
        Behavior::Answer("ok"),
        Behavior::Answer("pasted"),
    )));
    zbus::block_on(async {
        use coppy_desktop::gnome::popup::PanelAction;
        let (server, trusted) = fake_bridge(Arc::clone(&state)).await;
        let client = zbus::Connection::session().await.unwrap();
        let impostor = zbus::Connection::session().await.unwrap();
        let backend = GnomePopup::new(client, trusted);
        let mut events = Box::pin(backend.panel_menu_events());

        let mut waiting = Box::pin(events.next());
        assert!(prime(waiting.as_mut()).await.is_none());
        emit_panel_menu(&impostor, "quit").await;
        emit_panel_menu(&server, "open").await;
        emit_panel_menu(&server, "bogus").await;
        let none = future::or(waiting, async {
            async_io::Timer::after(Duration::from_millis(500)).await;
            None
        })
        .await;
        assert!(
            none.is_none(),
            "an impostor, `open` and an unknown action are dropped"
        );

        for (wire, expected) in [
            ("pause", PanelAction::Pause),
            ("ignore-next", PanelAction::IgnoreNext),
            ("preferences", PanelAction::Preferences),
            ("quit", PanelAction::Quit),
        ] {
            emit_panel_menu(&server, wire).await;
            assert_eq!(next_event(&mut events).await, Some(expected), "{wire}");
        }
        drop(server);
    });
}

#[test]
fn set_panel_icon_sends_the_typed_state_and_reports_a_refusal() {
    assert_private_bus();
    let _guard = bus_lock();
    zbus::block_on(async {
        use coppy_desktop::gnome::popup::PanelIconState;
        let menu = [
            "Open Coppy",
            "Pause capture",
            "Ignore next copy",
            "Preferences…",
            "Quit",
        ]
        .map(str::to_string);
        let wanted = PanelIconState {
            visible: true,
            icon: "io.github.smlblr.Coppy-panel-symbolic".to_string(),
            paused: true,
            ignore_next: false,
            label: "copied".to_string(),
            menu: menu.clone(),
        };
        // A value the contract refuses never leaves the app.
        let state = Arc::new(Mutex::new(FakeState::new(
            Behavior::Answer("ok"),
            Behavior::Answer("pasted"),
        )));
        let (server, trusted) = fake_bridge(Arc::clone(&state)).await;
        let client = zbus::Connection::session().await.unwrap();
        let backend = GnomePopup::new(client, trusted);
        let bad = PanelIconState {
            icon: "bad\nicon".to_string(),
            ..wanted.clone()
        };
        assert!(!backend.set_panel_icon(&bad).await);
        assert!(state.lock().unwrap().panel_calls.is_empty());
        drop(server);

        for (behavior, expected) in [
            (Behavior::Answer("ok"), true),
            (Behavior::AccessDenied, false),
            (Behavior::InvalidArgument, false),
            (Behavior::NoReply, false),
        ] {
            let state = Arc::new(Mutex::new(FakeState::new(
                Behavior::Answer("ok"),
                Behavior::Answer("pasted"),
            )));
            state.lock().unwrap().panel = behavior;
            let (server, trusted) = fake_bridge(Arc::clone(&state)).await;
            let client = zbus::Connection::session().await.unwrap();
            let backend = GnomePopup::new(client, trusted);
            assert_eq!(backend.set_panel_icon(&wanted).await, expected);
            let calls = state.lock().unwrap().panel_calls.clone();
            assert_eq!(calls.len(), 1);
            assert_eq!(calls[0]["visible"], "b:?");
            assert_eq!(calls[0]["paused"], "b:?");
            assert_eq!(calls[0]["ignore-next"], "b:?");
            assert_eq!(calls[0]["icon"], "s:io.github.smlblr.Coppy-panel-symbolic");
            assert_eq!(calls[0]["label"], "s:copied");
            assert_eq!(calls[0]["menu"], "as:?", "five labels as one string array");
            drop(server);
        }
    });
}
