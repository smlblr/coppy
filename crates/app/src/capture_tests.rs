//! App-level integration tests for capture: paused state and log redaction (TASK-1.3.2).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::thread;
use std::time::Duration;

use coppy_core::app1::App1Handler;
use coppy_core::store::Store;
use coppy_desktop::BridgeState;
use coppy_desktop::gnome::{BRIDGE_BUS_NAME, BRIDGE_OBJECT_PATH, SHELL_BUS_NAME};
use gtk4::gio;
use gtk4::gio::prelude::{SettingsExt, SettingsExtManual};
use gtk4::glib;
use zbus::interface;

use crate::application::{CoppyApp, PauseKind, is_gnome, pause_kind, should_forward};
use crate::banner::BridgeView;
use crate::capture_settings::CaptureSettingsReader;
use crate::settings;
use coppy_desktop::store_worker::Snapshot;

static BUS_LOCK: Mutex<()> = Mutex::new(());

/// TASK-3.1.3-R2: the guard of the workspace's bus tests. Claiming `org.gnome.Shell` or the
/// app's name on the user's login bus would disturb their own Coppy.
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
        let stat = std::fs::read_to_string(format!("/proc/{daemon}/stat")).unwrap();
        let ppid: u32 = stat
            .rsplit_once(')')
            .and_then(|(_, rest)| rest.split_whitespace().nth(1)?.parse().ok())
            .expect("read the bus daemon's parent from /proc/<pid>/stat");
        std::fs::read_to_string(format!("/proc/{ppid}/comm"))
            .map(|comm| comm.trim_end().to_string())
            .expect("read /proc/<ppid>/comm of the bus daemon's parent")
    });
    assert_eq!(
        parent, "dbus-run-sessio",
        "DBUS_SESSION_BUS_ADDRESS={address} is not the private bus `dbus-run-session` starts \
         (its daemon's parent is {parent:?}) — run the tests under dbus-run-session"
    );
}

pub(crate) fn bus_lock() -> MutexGuard<'static, ()> {
    assert_private_bus();
    let guard = BUS_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    zbus::block_on(async {
        let connection = zbus::Connection::session().await.unwrap();
        let dbus = zbus::fdo::DBusProxy::new(&connection).await.unwrap();
        for _ in 0..200 {
            let mut taken = false;
            for name in [BRIDGE_BUS_NAME, SHELL_BUS_NAME] {
                taken |= dbus.name_has_owner(name.try_into().unwrap()).await.unwrap();
            }
            if !taken {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("a previous test's double still owns the bridge or Shell name after 2 s");
    });
    guard
}

#[derive(Clone, Default)]
struct Buffer(Arc<Mutex<Vec<u8>>>);

struct BufferWriter(Arc<Mutex<Vec<u8>>>);

impl io::Write for BufferWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut guard = match self.0.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        guard.extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Buffer {
    type Writer = BufferWriter;
    fn make_writer(&'a self) -> Self::Writer {
        BufferWriter(self.0.clone())
    }
}

static LOG_BUF: OnceLock<Buffer> = OnceLock::new();

fn init_test_logging() -> Buffer {
    let buf = LOG_BUF.get_or_init(|| {
        let b = Buffer::default();
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing_subscriber::filter::LevelFilter::TRACE)
            .with_writer(b.clone())
            .with_ansi(false)
            .finish();
        let _ = tracing::subscriber::set_global_default(subscriber);
        tracing::callsite::rebuild_interest_cache();
        b
    });
    buf.clone()
}

#[derive(Clone)]
pub(crate) struct FakeBridge {
    pub(crate) data: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    fail_mime: Arc<Mutex<Option<String>>>,
    pub(crate) script: Arc<Mutex<BridgeScript>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FocusFailure {
    Error,
    Hang,
}

/// What TASK-3.1.2's `App1` tests record on and answer from the bridge's `WriteSelection`,
/// `FocusTarget`, `ReturnFocusAndPaste` and `TargetIsTerminal` members.
#[derive(Clone, Default)]
pub(crate) struct BridgeScript {
    pub(crate) writes: Vec<(String, usize)>,
    pub(crate) pastes: Vec<(u32, String)>,
    pub(crate) presents: Vec<HashMap<String, zbus::zvariant::OwnedValue>>,
    pub(crate) focus: (u32, String, String),
    pub(crate) focus_calls: usize,
    /// The order the token-less opening touched the bridge, so "FocusTarget before PresentPopup"
    /// is a failure the test can see.
    pub(crate) events: Vec<&'static str>,
    pub(crate) terminal_calls: Vec<u32>,
    pub(crate) focus_failure: Option<FocusFailure>,
    pub(crate) paste_result: String,
}

#[interface(name = "io.github.smlblr.Coppy.GnomeBridge1")]
impl FakeBridge {
    #[zbus(property)]
    fn protocol_version(&self) -> u32 {
        1
    }

    #[zbus(property)]
    fn shell_version(&self) -> &str {
        "47.0"
    }

    async fn read_selection(
        &self,
        _serial: u64,
        mime_type: String,
        fd: zbus::zvariant::OwnedFd,
    ) -> Result<u64, zbus::fdo::Error> {
        if let Some(fail) = self.fail_mime.lock().unwrap().as_ref() {
            if &mime_type == fail {
                return Err(zbus::fdo::Error::Failed(
                    "simulated read failure".to_string(),
                ));
            }
        }
        let bytes = self
            .data
            .lock()
            .unwrap()
            .get(&mime_type)
            .cloned()
            .unwrap_or_default();
        let len = bytes.len() as u64;
        let mut file = std::fs::File::from(std::os::fd::OwnedFd::from(fd));
        let _ = io::Write::write_all(&mut file, &bytes);
        drop(file);
        Ok(len)
    }

    fn write_selection(&self, mime_type: String, bytes: Vec<u8>) {
        self.script
            .lock()
            .unwrap()
            .writes
            .push((mime_type, bytes.len()));
    }

    async fn focus_target(&self) -> Result<(u32, String, String), zbus::fdo::Error> {
        let (failure, focus) = {
            let mut script = self.script.lock().unwrap();
            script.focus_calls += 1;
            script.events.push("focus");
            (script.focus_failure, script.focus.clone())
        };
        match failure {
            Some(FocusFailure::Error) => Err(zbus::fdo::Error::Failed(
                "simulated FocusTarget failure".to_string(),
            )),
            Some(FocusFailure::Hang) => std::future::pending().await,
            None => Ok(focus),
        }
    }

    fn return_focus_and_paste(&self, focus_token: u32, key_combo: String) -> String {
        let mut script = self.script.lock().unwrap();
        script.pastes.push((focus_token, key_combo));
        script.events.push("paste");
        script.paste_result.clone()
    }

    fn target_is_terminal(&self, focus_token: u32) -> bool {
        let mut script = self.script.lock().unwrap();
        script.terminal_calls.push(focus_token);
        script.events.push("terminal");
        false
    }

    /// Records the `PresentPopup` request the token-less openings place the popup with.
    fn present_popup(&self, request: HashMap<String, zbus::zvariant::OwnedValue>) -> String {
        let mut script = self.script.lock().unwrap();
        script.presents.push(request);
        script.events.push("present");
        "ok".to_string()
    }
}

/// A bridge double that claims no name: the display suite reaches it by the connection's unique
/// name (the headless shell already owns `io.github.smlblr.Coppy.GnomeBridge`).
pub(crate) async fn setup_fake_bridge_standalone() -> (zbus::Connection, FakeBridge) {
    let bridge = FakeBridge {
        data: Arc::new(Mutex::new(HashMap::new())),
        fail_mime: Arc::new(Mutex::new(None)),
        script: Arc::new(Mutex::new(BridgeScript::default())),
    };
    let conn = zbus::connection::Builder::session()
        .unwrap()
        .serve_at(BRIDGE_OBJECT_PATH, bridge.clone())
        .unwrap()
        .build()
        .await
        .unwrap();
    (conn, bridge)
}

pub(crate) async fn setup_fake_bridge() -> (zbus::Connection, FakeBridge) {
    let (conn, bridge) = setup_fake_bridge_standalone().await;
    conn.request_name_with_flags(
        SHELL_BUS_NAME,
        zbus::fdo::RequestNameFlags::DoNotQueue.into(),
    )
    .await
    .unwrap();
    conn.request_name_with_flags(
        BRIDGE_BUS_NAME,
        zbus::fdo::RequestNameFlags::DoNotQueue.into(),
    )
    .await
    .unwrap();
    (conn, bridge)
}

async fn emit_selection_changed(
    conn: &zbus::Connection,
    serial: u64,
    selection: &str,
    mime_types: &[&str],
    app_id: &str,
    wm_class: &str,
    from_coppy: bool,
) {
    let mimes: Vec<String> = mime_types.iter().map(|s| s.to_string()).collect();
    let body = (serial, selection, mimes, app_id, wm_class, from_coppy);
    conn.emit_signal(
        None::<&str>,
        BRIDGE_OBJECT_PATH,
        "io.github.smlblr.Coppy.GnomeBridge1",
        "SelectionChanged",
        &body,
    )
    .await
    .unwrap();
}

/// A test's first copy: the app subscribes in its own task after the bridge turns Ok, so the
/// first signal can go out before the match rule exists and is lost — a lost signal never
/// arrives late, so it is sent again until `landed` holds (TASK-3.1.5-R1, measured).
fn emit_until(
    ctx: &glib::MainContext,
    conn: &zbus::Connection,
    serial: u64,
    mime_types: &[&str],
    mut landed: impl FnMut() -> bool,
) -> bool {
    for _ in 0..5 {
        if landed() {
            return true;
        }
        zbus::block_on(emit_selection_changed(
            conn,
            serial,
            "clipboard",
            mime_types,
            "test-app",
            "test-app",
            false,
        ));
        wait_for(ctx, Duration::from_secs(1), &mut landed);
    }
    landed()
}

fn memory_settings() -> gio::Settings {
    let schema = settings::schema();
    let backend = gio::memory_settings_backend_new();
    gio::Settings::new_full(&schema, Some(&backend), None)
}

fn wait_for<F: FnMut() -> bool>(ctx: &glib::MainContext, timeout: Duration, mut cond: F) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    while std::time::Instant::now() < deadline {
        ctx.iteration(false);
        if cond() {
            return true;
        }
        thread::sleep(Duration::from_millis(5));
    }
    cond()
}

#[test]
fn session_desktop_detection_handles_colon_separated_gnome() {
    assert!(is_gnome("GNOME"));
    assert!(is_gnome("ubuntu:GNOME"));
    assert!(is_gnome("GNOME:GNOME-Classic"));
    assert!(is_gnome("gnome"));
    assert!(!is_gnome("KDE"));
    assert!(!is_gnome("X-Cinnamon"));
    assert!(!is_gnome("GNOME-Classic"));
    assert!(!is_gnome(""));
}

#[test]
fn a_full_database_pauses_as_disk_full() {
    use coppy_core::capture::{CaptureOutcome, ReadError, SelectionReader, on_selection_changed};
    use coppy_core::clock::SystemClock;
    use coppy_core::order::{PinTo, SortBy};
    use coppy_core::rules::{Selection, SelectionEvent};
    use coppy_core::store::{History, HistorySettings};

    struct Big;
    impl SelectionReader for Big {
        fn read(&mut self, _serial: u64, _mime: &str) -> Result<Vec<u8>, ReadError> {
            Ok(vec![b'x'; 64 * 1024])
        }
    }

    let temp = tempfile::tempdir().unwrap();
    let settings = HistorySettings {
        history_size: 200,
        max_bytes: 1024 * 1_048_576,
        sort_by: SortBy::LastCopiedAt,
        pin_to: PinTo::Top,
    };
    let mut history = History::open(temp.path(), SystemClock, settings).unwrap();
    let conn = history.store().connection();
    let pages: i64 = conn
        .query_row("PRAGMA page_count", [], |r| r.get(0))
        .unwrap();
    conn.execute_batch(&format!("PRAGMA max_page_count = {pages}"))
        .unwrap();

    let reader = CaptureSettingsReader::new(memory_settings());
    let event = SelectionEvent {
        serial: 1,
        selection: Selection::Clipboard,
        mime_types: vec!["text/plain".into()],
        app_id: String::new(),
        wm_class: String::new(),
        from_coppy: false,
    };
    let (outcome, _) = on_selection_changed(
        &event,
        &reader.snapshot_and_consume_ignore_next(),
        &mut Big,
        &mut history,
        &SystemClock,
    );
    match outcome {
        CaptureOutcome::Paused(err) => assert_eq!(pause_kind(&err), PauseKind::DiskFull),
        other => panic!("expected Paused, got {other:?}"),
    }
}

#[test]
fn paused_state_disk_full_and_resumes_when_space_restored() {
    let _log = init_test_logging();

    let _lock = bus_lock();
    let ctx = glib::MainContext::new();
    ctx.with_thread_default(|| {
        let (fake_conn, fake_bridge) = zbus::block_on(setup_fake_bridge());
        fake_bridge
            .data
            .lock()
            .unwrap()
            .insert("text/plain".into(), b"first-copy".to_vec());

        let temp = tempfile::tempdir().unwrap();
        let data_dir = temp.path().join("coppy");
        let settings = memory_settings();
        let reader = std::rc::Rc::new(CaptureSettingsReader::new(settings));

        let app_conn = zbus::block_on(zbus::Connection::session()).unwrap();
        let app = CoppyApp::new_with_config(app_conn, Some(data_dir.clone()), reader, None);
        app.start_bridge_tracking();

        assert!(
            wait_for(&ctx, Duration::from_secs(5), || {
                matches!(*app.bridge_state().borrow(), BridgeState::Ok { .. })
            }),
            "bridge failed to enter Ok state"
        );

        let mut store_opt = None;
        assert!(
            wait_for(&ctx, Duration::from_secs(5), || {
                if store_opt.is_none() {
                    store_opt = Store::open_in_shared(&data_dir).ok();
                }
                store_opt.is_some()
            }),
            "history store failed to open in shared mode"
        );
        let store = store_opt.unwrap();

        // 1. First event is stored cleanly
        assert!(
            emit_until(&ctx, &fake_conn, 1, &["text/plain"], || {
                store.load_items(false).map(|i| i.len()).unwrap_or(0) == 1
            }),
            "first event was not stored"
        );
        assert_eq!(*app.capture_paused().borrow(), None);

        // 2. Make blobs dir read-only -> next >256KiB blob write fails with WriteFailed
        let blobs_dir = data_dir.join("blobs");
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&blobs_dir, std::fs::Permissions::from_mode(0o500)).unwrap();

        fake_bridge
            .data
            .lock()
            .unwrap()
            .insert("text/plain".into(), vec![b'x'; 300_000]);
        zbus::block_on(emit_selection_changed(
            &fake_conn,
            2,
            "clipboard",
            &["text/plain"],
            "test-app",
            "test-app",
            false,
        ));

        assert!(
            wait_for(&ctx, Duration::from_secs(5), || {
                *app.capture_paused().borrow() == Some(PauseKind::WriteFailed)
            }),
            "capture_paused was not set to WriteFailed"
        );
        assert_eq!(
            store.load_items(false).unwrap().len(),
            1,
            "stored items must be untouched while paused"
        );

        // 3. Restore permissions -> next copy succeeds and clears pause
        std::fs::set_permissions(&blobs_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        fake_bridge
            .data
            .lock()
            .unwrap()
            .insert("text/plain".into(), b"third-copy".to_vec());
        zbus::block_on(emit_selection_changed(
            &fake_conn,
            3,
            "clipboard",
            &["text/plain"],
            "test-app",
            "test-app",
            false,
        ));

        assert!(
            wait_for(&ctx, Duration::from_secs(5), || {
                app.capture_paused().borrow().is_none()
                    && store.load_items(false).map(|i| i.len()).unwrap_or(0) == 2
            }),
            "capture did not resume after restoring write permissions"
        );

        zbus::block_on(async {
            let _ = fake_conn.release_name(BRIDGE_BUS_NAME).await;
            let _ = fake_conn.release_name(SHELL_BUS_NAME).await;
        });
    })
    .unwrap();
}

#[test]
fn log_redaction_contains_no_canary_nor_content_hashes() {
    let _lock = bus_lock();
    let log_buf = init_test_logging();
    {
        let mut guard = match log_buf.0.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        guard.clear();
    }

    let ctx = glib::MainContext::new();
    ctx.with_thread_default(|| {
        let (fake_conn, fake_bridge) = zbus::block_on(setup_fake_bridge());

        let canary = "SECRET-CANARY-1234";
        fake_bridge
            .data
            .lock()
            .unwrap()
            .insert("UTF8_STRING".into(), canary.as_bytes().to_vec());

        let temp = tempfile::tempdir().unwrap();
        let data_dir = temp.path().join("coppy");
        let settings = memory_settings();
        let reader = std::rc::Rc::new(CaptureSettingsReader::new(settings));

        let app_conn = zbus::block_on(zbus::Connection::session()).unwrap();
        let app = CoppyApp::new_with_config(app_conn, Some(data_dir.clone()), reader, None);
        app.start_bridge_tracking();

        assert!(
            wait_for(&ctx, Duration::from_secs(5), || {
                matches!(*app.bridge_state().borrow(), BridgeState::Ok { .. })
            }),
            "bridge failed to enter Ok state"
        );

        let mut store_opt = None;
        assert!(
            wait_for(&ctx, Duration::from_secs(5), || {
                if store_opt.is_none() {
                    store_opt = Store::open_in_shared(&data_dir).ok();
                }
                store_opt.is_some()
            }),
            "history store failed to open in shared mode"
        );
        let store = store_opt.unwrap();

        // 1. Successful capture with canary content
        if !emit_until(&ctx, &fake_conn, 10, &["UTF8_STRING"], || {
            store.load_items(false).map(|i| i.len()).unwrap_or(0) == 1
        }) {
            let guard = log_buf.0.lock().unwrap();
            let logs = String::from_utf8_lossy(&guard);
            panic!("event1 not stored, logs:\n{logs}");
        }

        // 2. Capture with failed text/html read
        *fake_bridge.fail_mime.lock().unwrap() = Some("text/html".to_string());
        fake_bridge
            .data
            .lock()
            .unwrap()
            .insert("UTF8_STRING".into(), format!("{canary}-two").into_bytes());
        zbus::block_on(emit_selection_changed(
            &fake_conn,
            11,
            "clipboard",
            &["UTF8_STRING", "text/html"],
            "test-app",
            "test-app",
            false,
        ));

        assert!(
            wait_for(&ctx, Duration::from_secs(5), || {
                store.load_items(false).map(|i| i.len()).unwrap_or(0) == 2
            }),
            "event2 not stored"
        );

        // 3. Write-error pause
        let blobs_dir = data_dir.join("blobs");
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&blobs_dir, std::fs::Permissions::from_mode(0o500)).unwrap();

        fake_bridge
            .data
            .lock()
            .unwrap()
            .insert("UTF8_STRING".into(), vec![b'a'; 300_000]);
        zbus::block_on(emit_selection_changed(
            &fake_conn,
            12,
            "clipboard",
            &["UTF8_STRING"],
            "test-app",
            "test-app",
            false,
        ));

        assert!(
            wait_for(&ctx, Duration::from_secs(5), || {
                *app.capture_paused().borrow() == Some(PauseKind::WriteFailed)
            }),
            "event3 not paused"
        );

        std::fs::set_permissions(&blobs_dir, std::fs::Permissions::from_mode(0o700)).unwrap();

        let log_bytes = log_buf.0.lock().unwrap().clone();
        let log_str = String::from_utf8_lossy(&log_bytes);
        assert!(!log_str.is_empty(), "log buffer must not be empty");
        assert!(
            !log_str.contains(canary),
            "canary {canary:?} was found in log output:\n{log_str}"
        );

        let has_64_hex = log_str
            .as_bytes()
            .windows(64)
            .any(|w| w.iter().all(|b| b.is_ascii_hexdigit()));
        assert!(
            !has_64_hex,
            "64-hex-digit hash run found in log output:\n{log_str}"
        );

        zbus::block_on(async {
            let _ = fake_conn.release_name(BRIDGE_BUS_NAME).await;
            let _ = fake_conn.release_name(SHELL_BUS_NAME).await;
        });
    })
    .unwrap();
}

#[test]
fn an_empty_offer_is_not_forwarded_so_it_cannot_use_up_ignore_next() {
    use coppy_core::rules::{Selection, SelectionEvent};
    let mut event = SelectionEvent {
        serial: 1,
        selection: Selection::Clipboard,
        mime_types: Vec::new(),
        app_id: String::new(),
        wm_class: String::new(),
        from_coppy: false,
    };
    assert!(!should_forward(&event));
    event.mime_types.push("text/plain".into());
    assert!(should_forward(&event));
}

// ---------- App1 handler: TASK-3.1.2 acceptance criteria 3, 4 and 5 ----------

fn vm_hwm_kb() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    status
        .lines()
        .find(|line| line.starts_with("VmHWM:"))
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap()
}

/// Drives one handler future to completion while the context keeps dispatching (the drain is a
/// `spawn_local` task: `MainContext::block_on` alone never polls it, and the call would hang).
/// It gives up after `RUN_ON_DEADLINE`: a reply that never comes once hung six test processes
/// for 1 h 40 min, and its 1 ms sleeps defeat `bounded.py`'s idle kill (TASK-3.2.4-R2).
pub(crate) fn run_on<T>(ctx: &glib::MainContext, fut: impl std::future::Future<Output = T>) -> T {
    use std::task::{Context, Poll, Waker};
    let mut fut = Box::pin(fut);
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    let deadline = std::time::Instant::now() + RUN_ON_DEADLINE;
    loop {
        assert!(
            std::time::Instant::now() < deadline,
            "run_on: the future did not finish within {RUN_ON_DEADLINE:?}"
        );
        match fut.as_mut().poll(&mut cx) {
            Poll::Ready(value) => return value,
            Poll::Pending => {
                // Not `iteration(true)`: the handler future is polled here, so a reply that
                // only wakes it would never wake the context either.
                ctx.iteration(false);
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }
}

pub(crate) const RUN_ON_DEADLINE: Duration = Duration::from_secs(10);

#[test]
#[should_panic(expected = "did not finish within")]
fn run_on_gives_up_instead_of_hanging() {
    let ctx = glib::MainContext::new();
    run_on(&ctx, std::future::pending::<()>());
}

/// Seeds one copy and waits for it to reach the shared store (the capture path, not SQL).
fn seed_copy(
    ctx: &glib::MainContext,
    fake_conn: &zbus::Connection,
    fake_bridge: &FakeBridge,
    store: &Store,
    serial: u64,
    mime: &str,
    bytes: Vec<u8>,
) {
    fake_bridge
        .data
        .lock()
        .unwrap()
        .insert(mime.to_string(), bytes);
    let count_before = store
        .load_items(false)
        .map(|items| items.len())
        .unwrap_or(0);
    if !emit_until(ctx, fake_conn, serial, &[mime], || {
        store
            .load_items(false)
            .map(|items| items.len())
            .unwrap_or(0)
            > count_before
    }) {
        panic!(
            "copy {serial} ({mime}) was not stored; load_items={:?}",
            store.load_items(false).map(|items| items.len())
        );
    }
}

fn views_by_number(
    ctx: &glib::MainContext,
    app: &CoppyApp,
    handler: &crate::app1_handler::App1RequestHandler,
    count: u32,
) -> Vec<(u32, coppy_core::app1::ItemView)> {
    // The snapshot reaches the handler a beat after the store commits (TASK-3.1.2): wait for it,
    // or `number` resolves against rows that are not there yet.
    assert!(
        wait_for(ctx, Duration::from_secs(5), || {
            app.latest_snapshot()
                .borrow()
                .as_ref()
                .map(|snapshot| snapshot.rows.len())
                .unwrap_or(0)
                == count as usize
        }),
        "the snapshot did not reach {count} rows"
    );
    (1..=count)
        .map(|number| {
            let view = run_on(ctx, handler.get(number, false)).unwrap();
            (number, view)
        })
        .collect()
}

#[test]
fn app1_select_writes_the_best_type_and_honours_the_cap_and_the_bridge() {
    let _lock = bus_lock();
    let ctx = glib::MainContext::new();
    ctx.with_thread_default(|| {
        let (fake_conn, fake_bridge) = zbus::block_on(setup_fake_bridge());
        fake_bridge
            .data
            .lock()
            .unwrap()
            .insert("text/plain".into(), b"first".to_vec());
        let temp = tempfile::tempdir().unwrap();
        let data_dir = temp.path().join("coppy");
        let reader = std::rc::Rc::new(CaptureSettingsReader::new(memory_settings()));
        let app_conn = zbus::block_on(zbus::Connection::session()).unwrap();
        let app = CoppyApp::new_with_config(app_conn, Some(data_dir.clone()), reader, None);
        app.start_bridge_tracking();
        let (handler, rx) = crate::app1_handler::app1_channel();
        app.serve_app1(rx);
        assert!(wait_for(&ctx, Duration::from_secs(5), || {
            matches!(*app.bridge_state().borrow(), BridgeState::Ok { .. })
        }));
        let mut store_opt = None;
        assert!(
            wait_for(&ctx, Duration::from_secs(5), || {
                if store_opt.is_none() {
                    store_opt = Store::open_in_shared(&data_dir).ok();
                }
                store_opt.is_some()
            }),
            "history store failed to open in shared mode"
        );
        let store = store_opt.unwrap();

        // (a) a text item goes out as text/plain;charset=utf-8, an image as image/png.
        seed_copy(
            &ctx,
            &fake_conn,
            &fake_bridge,
            &store,
            1,
            "text/plain",
            b"first".to_vec(),
        );
        seed_copy(
            &ctx,
            &fake_conn,
            &fake_bridge,
            &store,
            2,
            "image/png",
            vec![0x89, 0x50, 0x4e, 0x47, 1, 2, 3, 4],
        );
        let views = views_by_number(&ctx, &app, &handler, 2);
        let text_n = views
            .iter()
            .find(|(_, view)| view.types.iter().any(|t| t == "text/plain;charset=utf-8"))
            .map(|(number, _)| *number)
            .unwrap();
        let image_n = views
            .iter()
            .find(|(_, view)| view.types.iter().any(|t| t == "image/png"))
            .map(|(number, _)| *number)
            .unwrap();

        let title = run_on(&ctx, handler.select(text_n, false)).unwrap();
        assert_eq!(title, "first");
        assert_eq!(
            fake_bridge.script.lock().unwrap().writes.last(),
            Some(&("text/plain;charset=utf-8".to_string(), 5)),
            "the text item did not go out as plain text"
        );
        run_on(&ctx, handler.select(image_n, false)).unwrap();
        assert_eq!(
            fake_bridge.script.lock().unwrap().writes.last(),
            Some(&("image/png".to_string(), 8)),
            "the image did not go out as image/png"
        );

        // (b) a 2 MiB text-only item exceeds the 1 MiB bridge cap: TooLarge, no bridge call.
        seed_copy(
            &ctx,
            &fake_conn,
            &fake_bridge,
            &store,
            3,
            "text/plain",
            vec![b'x'; 2 * 1024 * 1024],
        );
        let count = store.load_items(false).unwrap().len() as u32;
        let big_n = views_by_number(&ctx, &app, &handler, count)
            .into_iter()
            .find(|(_, view)| {
                view.types.iter().any(|t| t == "text/plain;charset=utf-8")
                    && view.title.starts_with('x')
            })
            .map(|(number, _)| number)
            .unwrap();
        let writes_before = fake_bridge.script.lock().unwrap().writes.len();
        let error = run_on(&ctx, handler.select(big_n, false)).unwrap_err();
        assert!(
            matches!(error, coppy_core::app1::App1Error::TooLarge(_)),
            "2 MiB item: {error:?}"
        );
        assert_eq!(
            fake_bridge.script.lock().unwrap().writes.len(),
            writes_before,
            "TooLarge still called the bridge"
        );

        // (c) a bridge that is not Ok answers BridgeUnavailable.
        *app.bridge_state().borrow_mut() = BridgeState::Missing;
        let error = run_on(&ctx, handler.select(text_n, false)).unwrap_err();
        assert!(
            matches!(error, coppy_core::app1::App1Error::BridgeUnavailable(_)),
            "missing bridge: {error:?}"
        );
    })
    .unwrap();
}

#[test]
fn app1_select_paste_chains_focus_target_and_paste() {
    let _lock = bus_lock();
    let ctx = glib::MainContext::new();
    ctx.with_thread_default(|| {
        let (fake_conn, fake_bridge) = zbus::block_on(setup_fake_bridge());
        let temp = tempfile::tempdir().unwrap();
        let data_dir = temp.path().join("coppy");
        let gsettings = memory_settings();
        let reader = std::rc::Rc::new(CaptureSettingsReader::new(gsettings.clone()));
        let app_conn = zbus::block_on(zbus::Connection::session()).unwrap();
        let app = CoppyApp::new_with_config(app_conn, Some(data_dir.clone()), reader, None);
        app.start_bridge_tracking();
        let (handler, rx) = crate::app1_handler::app1_channel();
        app.serve_app1(rx);
        assert!(wait_for(&ctx, Duration::from_secs(5), || {
            matches!(*app.bridge_state().borrow(), BridgeState::Ok { .. })
        }));
        let mut store_opt = None;
        assert!(
            wait_for(&ctx, Duration::from_secs(5), || {
                if store_opt.is_none() {
                    store_opt = Store::open_in_shared(&data_dir).ok();
                }
                store_opt.is_some()
            }),
            "history store failed to open in shared mode"
        );
        let store = store_opt.unwrap();
        seed_copy(
            &ctx,
            &fake_conn,
            &fake_bridge,
            &store,
            1,
            "text/plain",
            b"paste-me".to_vec(),
        );
        fake_bridge.script.lock().unwrap().focus = (
            7,
            "org.example.Terminal".to_string(),
            "Terminal".to_string(),
        );
        fake_bridge.script.lock().unwrap().paste_result = "pasted".to_string();

        // ADR-017: with `cli-paste` off (the default) a paste request copies and sends no key.
        assert!(!gsettings.boolean("cli-paste"));
        let writes_before = fake_bridge.script.lock().unwrap().writes.len();
        let title = run_on(&ctx, handler.select(1, true)).unwrap();
        assert_eq!(title, "paste-me");
        assert_eq!(
            fake_bridge.script.lock().unwrap().writes.len(),
            writes_before + 1,
            "Select did not copy"
        );
        assert!(
            fake_bridge.script.lock().unwrap().pastes.is_empty(),
            "cli-paste off still sent ReturnFocusAndPaste"
        );

        // (d) Select(n, true) goes FocusTarget -> choose_combo's key -> ReturnFocusAndPaste.
        gsettings.set_boolean("cli-paste", true).unwrap();
        let title = run_on(&ctx, handler.select(1, true)).unwrap();
        assert_eq!(title, "paste-me");
        let target = coppy_desktop::popup::Target {
            token: coppy_desktop::popup::FocusToken(7),
            app_id: "org.example.Terminal".to_string(),
            wm_class: "Terminal".to_string(),
            is_terminal: false,
        };
        let expected_combo = coppy_desktop::popup::choose_combo(&target, &Default::default());
        assert_eq!(
            fake_bridge.script.lock().unwrap().pastes,
            vec![(7, expected_combo.as_wire().to_string())],
            "the paste did not use choose_combo's key"
        );

        // (d) on "no-target" the title still returns and the paste-failed notification is sent.
        let sent = || crate::app1_handler::PASTE_FAILED_SENT.with(std::cell::Cell::get);
        let sent_before = sent();
        fake_bridge.script.lock().unwrap().paste_result = "no-target".to_string();
        let title = run_on(&ctx, handler.select(1, true)).unwrap();
        assert_eq!(title, "paste-me");
        assert_eq!(
            sent(),
            sent_before + 1,
            "a missed paste sent no notification"
        );

        // FocusTarget naming no window: nothing to paste into, so the notification again.
        let pastes_before = fake_bridge.script.lock().unwrap().pastes.len();
        fake_bridge.script.lock().unwrap().focus = (0, String::new(), String::new());
        let title = run_on(&ctx, handler.select(1, true)).unwrap();
        assert_eq!(title, "paste-me");
        assert_eq!(
            sent(),
            sent_before + 2,
            "no focus target sent no notification"
        );
        assert_eq!(
            fake_bridge.script.lock().unwrap().pastes.len(),
            pastes_before
        );

        // TASK-3.1.2-R2: a FocusTarget that answers a D-Bus error sends the notification and
        // never calls ReturnFocusAndPaste.
        let sent_before = sent();
        fake_bridge.script.lock().unwrap().focus_failure = Some(FocusFailure::Error);
        let title = run_on(&ctx, handler.select(1, true)).unwrap();
        assert_eq!(title, "paste-me");
        assert_eq!(
            sent(),
            sent_before + 1,
            "a FocusTarget error sent no notification"
        );
        assert_eq!(
            fake_bridge.script.lock().unwrap().pastes.len(),
            pastes_before,
            "a FocusTarget error still tried to paste"
        );

        // ... and one that never answers is bounded by focus_target's timeout.
        let sent_before = sent();
        fake_bridge.script.lock().unwrap().focus_failure = Some(FocusFailure::Hang);
        let title = run_on(&ctx, handler.select(1, true)).unwrap();
        assert_eq!(title, "paste-me");
        assert_eq!(
            sent(),
            sent_before + 1,
            "a FocusTarget timeout sent no notification"
        );
        assert_eq!(
            fake_bridge.script.lock().unwrap().pastes.len(),
            pastes_before,
            "a FocusTarget timeout still tried to paste"
        );
        // The hanging FocusTarget is still parked in the fake connection's executor; close it so
        // the next test on the shared private bus can claim the bridge and Shell names.
        zbus::block_on(fake_conn.close()).unwrap();
    })
    .unwrap();
}

#[test]
fn app1_delete_clear_read_content_and_the_echo_merge() {
    let _lock = bus_lock();
    let ctx = glib::MainContext::new();
    ctx.with_thread_default(|| {
        let (fake_conn, fake_bridge) = zbus::block_on(setup_fake_bridge());
        let temp = tempfile::tempdir().unwrap();
        let data_dir = temp.path().join("coppy");
        let gsettings = memory_settings();
        let reader = std::rc::Rc::new(CaptureSettingsReader::new(gsettings.clone()));
        let app_conn = zbus::block_on(zbus::Connection::session()).unwrap();
        let app = CoppyApp::new_with_config(app_conn, Some(data_dir.clone()), reader, None);
        app.start_bridge_tracking();
        let (handler, rx) = crate::app1_handler::app1_channel();
        app.serve_app1(rx);
        assert!(wait_for(&ctx, Duration::from_secs(5), || {
            matches!(*app.bridge_state().borrow(), BridgeState::Ok { .. })
        }));
        let mut store_opt = None;
        assert!(
            wait_for(&ctx, Duration::from_secs(5), || {
                if store_opt.is_none() {
                    store_opt = Store::open_in_shared(&data_dir).ok();
                }
                store_opt.is_some()
            }),
            "history store failed to open in shared mode"
        );
        let store = store_opt.unwrap();

        // (e) Delete removes exactly item n from the next snapshot.
        seed_copy(
            &ctx,
            &fake_conn,
            &fake_bridge,
            &store,
            1,
            "text/plain",
            b"keep".to_vec(),
        );
        seed_copy(
            &ctx,
            &fake_conn,
            &fake_bridge,
            &store,
            2,
            "text/plain",
            b"drop".to_vec(),
        );
        let views = views_by_number(&ctx, &app, &handler, 2);
        let drop_n = views
            .iter()
            .find(|(_, view)| view.text.as_deref() == Some("drop"))
            .map(|(number, _)| *number)
            .unwrap();
        run_on(&ctx, handler.delete(drop_n)).unwrap();
        assert!(
            wait_for(&ctx, Duration::from_secs(5), || {
                store
                    .load_items(false)
                    .map(|items| items.len())
                    .unwrap_or(0)
                    == 1
            }),
            "Delete did not remove exactly one item"
        );
        // `number` is a position in the display list, so the survivor is re-resolved (D9).
        assert_eq!(
            views_by_number(&ctx, &app, &handler, 1)
                .remove(0)
                .1
                .text
                .as_deref(),
            Some("keep")
        );

        // AC 5: a Select echo merges by hash (§5.2) — the count does not change.
        let count_before_echo = store.load_items(false).unwrap().len();
        fake_bridge
            .data
            .lock()
            .unwrap()
            .insert("text/plain".into(), b"keep".to_vec());
        run_on(&ctx, handler.select(1, false)).unwrap();
        zbus::block_on(emit_selection_changed(
            &fake_conn,
            3,
            "clipboard",
            &["text/plain"],
            "org.example",
            "Example",
            false,
        ));
        thread::sleep(Duration::from_millis(300));
        for _ in 0..20 {
            ctx.iteration(false);
        }
        assert_eq!(
            store.load_items(false).unwrap().len(),
            count_before_echo,
            "the Select echo created a second item"
        );
        // The merge lands within ~30 ms and gives the item a new id (MEMORY trap): wait for the
        // copy count to prove it merged before anything holds an id.
        assert!(
            wait_for(&ctx, Duration::from_secs(5), || {
                store
                    .load_items(false)
                    .unwrap()
                    .iter()
                    .any(|item| item.title == "keep" && item.number_of_copies == 2)
            }),
            "the echo did not merge into the keep item"
        );

        // (f) Clear(false) keeps pins, Clear(true) removes them.
        let worker = app.active_worker().borrow().clone().unwrap();
        let keep_id = store
            .load_items(false)
            .unwrap()
            .iter()
            .find(|item| item.title == "keep")
            .map(|item| item.id)
            .unwrap();
        worker.pin_blocking(keep_id).unwrap();
        seed_copy(
            &ctx,
            &fake_conn,
            &fake_bridge,
            &store,
            4,
            "text/plain",
            b"unpinned".to_vec(),
        );
        // AC 4: with clear-system-clipboard on, Clear empties the clipboard through a zero-byte
        // WriteSelection (§5.4; TASK-3.1.1 case 8g measured that it owns the selection).
        gsettings
            .set_boolean("clear-system-clipboard", true)
            .unwrap();
        let writes_before_clear = fake_bridge.script.lock().unwrap().writes.len();
        run_on(&ctx, handler.clear(false)).unwrap();
        assert_eq!(
            fake_bridge.script.lock().unwrap().writes[writes_before_clear..],
            [("text/plain;charset=utf-8".to_string(), 0)],
            "Clear(false) did not empty the clipboard with a zero-byte write"
        );
        if !wait_for(&ctx, Duration::from_secs(5), || {
            let items = store.load_items(false).unwrap();
            items.len() == 1 && items[0].pin.is_some()
        }) {
            let items = store.load_items(false).unwrap();
            let dump: Vec<(String, Option<String>)> = items
                .iter()
                .map(|item| (item.title.clone(), item.pin.clone()))
                .collect();
            panic!("Clear(false) did not keep exactly the pin: {dump:?}");
        }
        run_on(&ctx, handler.clear(true)).unwrap();
        assert!(
            wait_for(&ctx, Duration::from_secs(5), || {
                store
                    .load_items(false)
                    .map(|items| items.len())
                    .unwrap_or(0)
                    == 0
            }),
            "Clear(true) kept items"
        );
    })
    .unwrap();
}

#[test]
fn app1_read_content_streams_a_20_mib_blob_seeded_at_store_level() {
    use coppy_core::clock::SystemClock;
    use coppy_core::content::{Content, NewItem};
    use coppy_core::order::{PinTo, SortBy};
    use coppy_core::store::{History, HistorySettings};

    let _lock = bus_lock();
    let ctx = glib::MainContext::new();
    ctx.with_thread_default(|| {
        let (_fake_conn, _fake_bridge) = zbus::block_on(setup_fake_bridge());
        let temp = tempfile::tempdir().unwrap();
        let data_dir = temp.path().join("coppy");

        // Capture caps one type at 10 MiB (MAX_TYPE_BYTES); D20's 64 MiB items only appear
        // through History::add, so the streaming case seeds its 20 MiB blob at store level.
        {
            let mut history = History::open(
                &data_dir,
                SystemClock,
                HistorySettings {
                    history_size: 200,
                    max_bytes: 1024 * 1_048_576,
                    sort_by: SortBy::LastCopiedAt,
                    pin_to: PinTo::Top,
                },
            )
            .unwrap();
            history
                .add(NewItem {
                    application: None,
                    first_copied_at: 1,
                    last_copied_at: 1,
                    number_of_copies: 1,
                    pin: None,
                    title: "big".to_string(),
                    title_is_alias: false,
                    contents: vec![Content {
                        mime_type: "image/png".to_string(),
                        bytes: vec![0xAB; 20 * 1024 * 1024],
                    }],
                })
                .unwrap();
        }

        let reader = std::rc::Rc::new(CaptureSettingsReader::new(memory_settings()));
        let app_conn = zbus::block_on(zbus::Connection::session()).unwrap();
        let app = CoppyApp::new_with_config(app_conn, Some(data_dir.clone()), reader, None);
        let (handler, rx) = crate::app1_handler::app1_channel();
        app.serve_app1(rx);

        let store = {
            let mut opened = None;
            assert!(
                wait_for(&ctx, Duration::from_secs(5), || {
                    if opened.is_none() {
                        opened = Store::open_in_shared(&data_dir).ok();
                    }
                    opened.is_some()
                }),
                "the pre-seeded store failed to open"
            );
            opened.unwrap()
        };
        assert_eq!(store.load_items(false).unwrap().len(), 1);

        // A start-up publishes no snapshot without a change (TASK-3.1.2): pin and unpin to make
        // one, leaving the item as it was.
        let worker = app.active_worker().borrow().clone().unwrap();
        let item_id = store.load_items(false).unwrap()[0].id;
        worker.pin_blocking(item_id).unwrap();
        worker.unpin_blocking(item_id).unwrap();
        let _ = views_by_number(&ctx, &app, &handler, 1);
        let (mut pipe_reader, pipe_writer) = std::io::pipe().unwrap();
        let drain = thread::spawn(move || {
            // Sum, do not keep: VmHWM is process-wide, and a sink Vec would fail the bound the
            // handler is measured against (TASK-3.1.2 criterion 3).
            let mut chunk = [0u8; 64 * 1024];
            let mut total = 0u64;
            let mut sum = 0u64;
            loop {
                let read = std::io::Read::read(&mut pipe_reader, &mut chunk).unwrap();
                if read == 0 {
                    break;
                }
                total += read as u64;
                sum = sum.wrapping_add(chunk[..read].iter().map(|byte| *byte as u64).sum::<u64>());
            }
            (total, sum)
        });
        let file = std::fs::File::from(std::os::fd::OwnedFd::from(pipe_writer));
        // An earlier test's peak would hide this one's (TASK-3.1.2-R1): "5" resets VmHWM to RSS.
        std::fs::write("/proc/self/clear_refs", "5").unwrap();
        let before = vm_hwm_kb();
        let written = ctx
            .block_on(handler.read_content(1, "image/png".to_string(), file))
            .unwrap();
        let (total, sum) = drain.join().unwrap();
        let after = vm_hwm_kb();
        assert_eq!(written, 20 * 1024 * 1024);
        assert_eq!(total, 20 * 1024 * 1024);
        assert_eq!(sum, 0xABu64.wrapping_mul(20 * 1024 * 1024));
        assert!(
            after < before + 4096,
            "the handler's peak RSS grew by {} kB",
            after - before
        );
    })
    .unwrap();
}

/// TASK-3.2.1: a running app reads capture settings afresh for every event and applies history
/// settings at the next add; `show-special-symbols` regenerates titles through the worker.
#[test]
fn live_settings_apply_at_the_next_capture_add_and_symbol_change() {
    let _lock = bus_lock();
    let ctx = glib::MainContext::new();
    ctx.with_thread_default(|| {
        let rig = app1_rig(&ctx, |_| {});
        let emit = |serial: u64, mime: &str, bytes: &[u8]| {
            rig.fake_bridge
                .data
                .lock()
                .unwrap()
                .insert(mime.to_string(), bytes.to_vec());
            zbus::block_on(emit_selection_changed(
                &rig.fake_conn,
                serial,
                "clipboard",
                &[mime],
                "test-app",
                "test-app",
                false,
            ));
        };
        let count = || rig.store.load_items(false).unwrap().len();

        rig.gsettings.set_strv("enabled-types", ["text"]).unwrap();
        emit(1, "image/png", b"not-a-png");
        let _ = wait_for(&ctx, Duration::from_millis(300), || false);
        assert_eq!(count(), 0, "an image was stored after images were disabled");

        rig.gsettings
            .set_strv("enabled-types", ["text", "images"])
            .unwrap();
        emit(2, "image/png", b"still-not-a-png");
        assert!(
            wait_for(&ctx, Duration::from_secs(2), || count() == 1),
            "re-enabling images did not apply at the next capture"
        );

        rig.gsettings
            .set_strv("ignore-regexp", ["^secret"])
            .unwrap();
        emit(3, "text/plain", b"secret value");
        let _ = wait_for(&ctx, Duration::from_millis(300), || false);
        assert_eq!(count(), 1, "a new ignore regexp did not apply");

        emit(4, "text/plain", b"   foo   ");
        assert!(wait_for(&ctx, Duration::from_secs(2), || count() == 2));
        let titles = || {
            rig.store
                .load_items(false)
                .unwrap()
                .into_iter()
                .map(|item| item.title)
                .collect::<Vec<_>>()
        };
        assert!(
            titles().iter().any(|title| title == "···foo···"),
            "special symbols were not applied on capture: {:?}",
            titles()
        );

        rig.gsettings
            .set_boolean("show-special-symbols", false)
            .unwrap();
        assert!(
            wait_for(&ctx, Duration::from_secs(2), || {
                titles().iter().any(|title| title == "foo")
            }),
            "show-special-symbols did not regenerate titles: {:?}",
            titles()
        );

        rig.gsettings.set_int("history-size", 1).unwrap();
        emit(5, "text/plain", b"newest");
        assert!(
            wait_for(&ctx, Duration::from_secs(2), || count() == 1),
            "a lowered history-size did not trim at the next add: {:?}",
            titles()
        );
        assert_eq!(titles(), vec!["newest".to_string()]);

        // sort-by updates the worker immediately; first-copied-at reverses the last-copied order.
        rig.gsettings.set_int("history-size", 200).unwrap();
        emit(6, "text/plain", b"A");
        assert!(wait_for(&ctx, Duration::from_secs(2), || count() == 2));
        thread::sleep(Duration::from_millis(5));
        emit(7, "text/plain", b"B");
        assert!(wait_for(&ctx, Duration::from_secs(2), || count() == 3));
        // Re-copy A: its first-copied time stays older than B's, its last-copied time becomes
        // the newest — the two sort keys now disagree.
        emit(8, "text/plain", b"A");
        assert!(
            wait_for(&ctx, Duration::from_secs(2), || {
                rig.app
                    .latest_snapshot()
                    .borrow()
                    .as_ref()
                    .and_then(|snapshot| snapshot.rows.first())
                    .is_some_and(|row| row.title == "A")
            }),
            "the re-copy did not move A to the top of last-copied-at"
        );
        rig.gsettings
            .set_string("sort-by", "first-copied-at")
            .unwrap();
        assert!(
            wait_for(&ctx, Duration::from_secs(2), || {
                let ordering = |snapshot: &coppy_desktop::store_worker::Snapshot| {
                    let position = |title: &str| {
                        snapshot
                            .rows
                            .iter()
                            .position(|row| row.title == title)
                            .unwrap_or(usize::MAX)
                    };
                    position("B") < position("A")
                };
                rig.app
                    .latest_snapshot()
                    .borrow()
                    .as_ref()
                    .is_some_and(|snapshot| ordering(snapshot))
            }),
            "sort-by did not reorder the next snapshot: {:?}",
            rig.app
                .latest_snapshot()
                .borrow()
                .as_ref()
                .map(|snapshot| snapshot
                    .rows
                    .iter()
                    .map(|row| (row.title.clone(), row.first_copied_at, row.last_copied_at))
                    .collect::<Vec<_>>())
        );

        // The pin alphabet follows a changed in-popup shortcut (TASK-3.2.1); the handler sends
        // this same reader result to the worker.
        rig.gsettings.set_string("pin-shortcut", "<Alt>a").unwrap();
        assert!(
            !rig.app.settings_reader().read_pin_alphabet().contains(&'a'),
            "pin-shortcut did not remove its key from the pin alphabet"
        );
    })
    .unwrap();
}

// ---------- Panel icon: TASK-3.2.4, TASK-3.2.4-R1 ----------

#[derive(Default)]
struct FakeStatusNotifierWatcher {
    items: Arc<Mutex<Vec<String>>>,
    dying: Arc<Mutex<Vec<String>>>,
}

#[zbus::interface(name = "org.kde.StatusNotifierWatcher")]
impl FakeStatusNotifierWatcher {
    /// Ubuntu's host folds a registration under a name whose item is still being torn down.
    fn register_status_notifier_item(&self, service: String) {
        if self.dying.lock().unwrap().contains(&service) {
            return;
        }
        self.items.lock().unwrap().push(service);
    }

    #[zbus(signal)]
    async fn status_notifier_item_unregistered(
        emitter: &zbus::object_server::SignalEmitter<'_>,
        service: &str,
    ) -> zbus::Result<()>;

    #[zbus(property)]
    fn is_status_notifier_host_registered(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn protocol_version(&self) -> i32 {
        0
    }
}

struct FakeWatcher {
    connection: zbus::Connection,
    items: Arc<Mutex<Vec<String>>>,
    dying: Arc<Mutex<Vec<String>>>,
}

impl FakeWatcher {
    /// The host's 500 ms grace after an item's owner vanished (Ubuntu's `util.js`).
    fn vanish(&self, service: &str) {
        self.dying.lock().unwrap().push(service.to_string());
        let (items, dying, service) = (self.items.clone(), self.dying.clone(), service.to_string());
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(500));
            items.lock().unwrap().retain(|item| *item != service);
            dying.lock().unwrap().retain(|item| *item != service);
        });
    }

    /// The host dropped the item while both stay up.
    async fn unregister(&self, service: &str) {
        self.items.lock().unwrap().retain(|item| item != service);
        let emitter =
            zbus::object_server::SignalEmitter::new(&self.connection, "/StatusNotifierWatcher")
                .unwrap();
        FakeStatusNotifierWatcher::status_notifier_item_unregistered(&emitter, service)
            .await
            .unwrap();
    }
}

/// Claims `org.kde.StatusNotifierWatcher`: Ubuntu's AppIndicator extension hosts the real one.
/// A previous test's connection can take a moment to release it, so the claim retries.
async fn claim_watcher() -> FakeWatcher {
    let items = Arc::new(Mutex::new(Vec::new()));
    let dying = Arc::new(Mutex::new(Vec::new()));
    let watcher = FakeStatusNotifierWatcher {
        items: items.clone(),
        dying: dying.clone(),
    };
    let connection = zbus::connection::Builder::session()
        .unwrap()
        .serve_at("/StatusNotifierWatcher", watcher)
        .unwrap()
        .build()
        .await
        .unwrap();
    for _ in 0..200 {
        let reply = connection
            .request_name_with_flags(
                zbus::names::WellKnownName::try_from(crate::tray::WATCHER_NAME).unwrap(),
                zbus::fdo::RequestNameFlags::DoNotQueue.into(),
            )
            .await
            .unwrap();
        if matches!(reply, zbus::fdo::RequestNameReply::PrimaryOwner) {
            return FakeWatcher {
                connection,
                items,
                dying,
            };
        }
        thread::sleep(Duration::from_millis(10));
    }
    panic!("the fake StatusNotifierWatcher name stayed taken");
}

type MenuNode = (
    i32,
    HashMap<String, zbus::zvariant::OwnedValue>,
    Vec<zbus::zvariant::OwnedValue>,
);

async fn menu_layout(connection: &zbus::Connection) -> (u32, Vec<MenuNode>) {
    let reply = connection
        .call_method(
            Some(crate::tray::last_item_name().as_str()),
            crate::tray::MENU_PATH,
            Some("com.canonical.dbusmenu"),
            "GetLayout",
            &(0i32, -1i32, Vec::<String>::new()),
        )
        .await
        .unwrap();
    let (revision, root): (u32, MenuNode) = reply.body().deserialize().unwrap();
    let children = root
        .2
        .iter()
        .filter_map(|child| child.downcast_ref::<MenuNode>().ok())
        .collect();
    (revision, children)
}

async fn group_properties(
    connection: &zbus::Connection,
    ids: Vec<i32>,
) -> Vec<(i32, HashMap<String, zbus::zvariant::OwnedValue>)> {
    let reply = connection
        .call_method(
            Some(crate::tray::last_item_name().as_str()),
            crate::tray::MENU_PATH,
            Some("com.canonical.dbusmenu"),
            "GetGroupProperties",
            &(ids, Vec::<String>::new()),
        )
        .await
        .unwrap();
    reply.body().deserialize().unwrap()
}

fn text_property(props: &HashMap<String, zbus::zvariant::OwnedValue>, key: &str) -> Option<String> {
    props
        .get(key)
        .and_then(|value| String::try_from(value.clone()).ok())
}

async fn tray_string_property(connection: &zbus::Connection, name: &str) -> String {
    let reply = connection
        .call_method(
            Some(crate::tray::last_item_name().as_str()),
            crate::tray::ITEM_PATH,
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &("org.kde.StatusNotifierItem", name),
        )
        .await
        .unwrap();
    let (value,): (zbus::zvariant::OwnedValue,) = reply.body().deserialize().unwrap();
    String::try_from(value).unwrap()
}

async fn activate_item(connection: &zbus::Connection, x: i32, y: i32) {
    connection
        .call_method(
            Some(crate::tray::last_item_name().as_str()),
            crate::tray::ITEM_PATH,
            Some("org.kde.StatusNotifierItem"),
            "Activate",
            &(x, y),
        )
        .await
        .unwrap();
}

async fn dbusmenu_event(connection: &zbus::Connection, id: i32) {
    let data = zbus::zvariant::Value::from(0i32);
    connection
        .call_method(
            Some(crate::tray::last_item_name().as_str()),
            crate::tray::MENU_PATH,
            Some("com.canonical.dbusmenu"),
            "Event",
            &(id, "clicked", data, 0u32),
        )
        .await
        .unwrap();
}

fn unpinned_snapshot(title: &str) -> Snapshot {
    use coppy_core::store::ContentKinds;
    Snapshot {
        generation: 1,
        rows: vec![coppy_core::store::Summary {
            id: 1,
            title: title.to_string(),
            pin: None,
            application: None,
            first_copied_at: 1,
            last_copied_at: 1,
            number_of_copies: 1,
            kinds: ContentKinds {
                text: true,
                ..ContentKinds::default()
            },
            ocr_text: false,
        }],
    }
}

fn icon_theme_has(name: &str) -> bool {
    let dir = std::path::PathBuf::from(crate::tray::icon_theme_path());
    dir.join(format!("{name}.svg")).is_file() || dir.join(format!("{name}.png")).is_file()
}

#[test]
fn the_panel_menu_publishes_labels_types_and_the_ayatana_label() {
    let _lock = bus_lock();
    let ctx = glib::MainContext::new();
    ctx.with_thread_default(|| {
        zbus::block_on(async {
            let _watcher = claim_watcher().await;
            let connection = zbus::Connection::session().await.unwrap();
            let (tx, _rx) = async_channel::unbounded();
            let tray = crate::tray::Tray::new(connection.clone(), tx);
            tray.serve().await;
            assert!(
                tray.host_available(),
                "the item did not register with the fake watcher"
            );

            // The order Ubuntu's host draws, and the labels it reads through GetGroupProperties.
            let (revision, children) = menu_layout(&connection).await;
            assert_eq!(revision, 1, "the first layout revision");
            let labels: Vec<String> = children
                .iter()
                .map(|(_, props, _)| text_property(props, "label").unwrap_or_default())
                .collect();
            assert_eq!(
                labels,
                vec![
                    gettextrs::gettext("Open Coppy"),
                    String::new(),
                    "Pause capture".to_string(),
                    "Ignore next copy".to_string(),
                    String::new(),
                    "Preferences…".to_string(),
                    "Quit".to_string(),
                ]
            );
            assert_eq!(children[1].0, crate::tray::ID_OPEN_SEPARATOR);
            assert_eq!(children[4].0, crate::tray::ID_SEPARATOR);

            let ids: Vec<i32> = children.iter().map(|(id, _, _)| *id).collect();
            let rows = group_properties(&connection, ids).await;
            assert_eq!(rows.len(), children.len());
            for ((id, _props, _), (row_id, row)) in children.iter().zip(&rows) {
                assert_eq!(id, row_id);
                let item_type = text_property(row, "type").expect("every item names its type");
                assert!(
                    item_type == "standard" || item_type == "separator",
                    "{row_id}: dbusmenu type must be standard or separator, got {item_type}"
                );
                if item_type == "standard" {
                    assert!(
                        text_property(row, "label").is_some_and(|label| !label.is_empty()),
                        "{row_id}: a standard item shows its label"
                    );
                }
                assert!(row.contains_key("enabled"), "{row_id}: enabled");
                assert!(row.contains_key("visible"), "{row_id}: visible");
            }
            // The checkmark lives in toggle-type, not in `type`.
            let pause = rows
                .iter()
                .find(|(id, _)| *id == crate::tray::ID_PAUSE)
                .map(|(_, props)| props)
                .expect("Pause capture");
            assert_eq!(
                text_property(pause, "toggle-type").as_deref(),
                Some("checkmark")
            );
            assert!(pause.contains_key("toggle-state"));

            // A non-empty name list filters to those names.
            let filtered = group_properties(&connection, vec![crate::tray::ID_PAUSE]).await;
            let pause_reply = connection
                .call_method(
                    Some(crate::tray::last_item_name().as_str()),
                    crate::tray::MENU_PATH,
                    Some("com.canonical.dbusmenu"),
                    "GetGroupProperties",
                    &(
                        vec![crate::tray::ID_PAUSE],
                        vec!["toggle-state".to_string()],
                    ),
                )
                .await
                .unwrap();
            let filtered_names: Vec<(i32, HashMap<String, zbus::zvariant::OwnedValue>)> =
                pause_reply.body().deserialize().unwrap();
            assert_eq!(filtered_names.len(), 1);
            assert_eq!(filtered_names[0].1.len(), 1);
            assert!(filtered_names[0].1.contains_key("toggle-state"));
            assert_eq!(filtered.len(), 1);

            // The recent-copy label is the SNI's XAyatanaLabel, not the menu's root label.
            let settings = memory_settings();
            assert!(!settings.boolean("show-recent-copy-in-panel"));
            let snapshot = unpinned_snapshot("  a recent\ncopy that is much longer than twenty  ");
            settings
                .set_boolean("show-recent-copy-in-panel", true)
                .unwrap();
            tray.update(&settings, Some(&snapshot), false);
            assert_eq!(
                tray_string_property(&connection, "XAyatanaLabel").await,
                crate::tray::panel_label(&snapshot.rows[0].title)
            );
            assert_eq!(
                tray_string_property(&connection, "XAyatanaLabelGuide").await,
                crate::tray::LABEL_GUIDE
            );
            let (_, children) = menu_layout(&connection).await;
            assert!(
                text_property(&children[0].1, "label").is_some(),
                "the *Open* item keeps its label"
            );
            tray.update(&settings, None, false);
            assert_eq!(tray_string_property(&connection, "XAyatanaLabel").await, "");
            tray.stop().await;
        });
    })
    .unwrap();
}

#[test]
fn a_watcher_that_appears_later_registers_the_item() {
    let _lock = bus_lock();
    let ctx = glib::MainContext::new();
    ctx.with_thread_default(|| {
        zbus::block_on(async {
            let connection = zbus::Connection::session().await.unwrap();
            let dbus = zbus::fdo::DBusProxy::new(&connection).await.unwrap();
            for _ in 0..200 {
                if !dbus
                    .name_has_owner(crate::tray::WATCHER_NAME.try_into().unwrap())
                    .await
                    .unwrap()
                {
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
            let (tx, _rx) = async_channel::unbounded();
            let tray = crate::tray::Tray::new(connection.clone(), tx);
            tray.serve().await;
            assert!(!tray.host_available(), "a host without a watcher");
            assert!(
                !dbus
                    .name_has_owner(crate::tray::last_item_name().as_str().try_into().unwrap())
                    .await
                    .unwrap(),
                "an item was served without a tray host"
            );

            // Claim the watcher: the watch re-registers without a restart (H1).
            let watcher = claim_watcher().await;
            assert!(
                wait_for(&ctx, Duration::from_secs(5), || {
                    watcher
                        .items
                        .lock()
                        .unwrap()
                        .iter()
                        .any(|item| *item == crate::tray::last_item_name())
                }),
                "the item did not register when the watcher appeared"
            );
            // Set once the host's reply is in, a beat after the host lists the item.
            assert!(
                wait_for(&ctx, Duration::from_secs(1), || tray.host_available()),
                "host_available after the registration"
            );
            assert_eq!(
                *watcher.items.lock().unwrap(),
                vec![crate::tray::last_item_name()]
            );

            // Release and re-claim: a new watcher instance gets the item again.
            watcher
                .connection
                .release_name(
                    zbus::names::WellKnownName::try_from(crate::tray::WATCHER_NAME).unwrap(),
                )
                .await
                .unwrap();
            assert!(
                wait_for(&ctx, Duration::from_secs(5), || !tray.host_available()),
                "a lost watcher must clear host_available"
            );
            let again = claim_watcher().await;
            assert!(
                wait_for(&ctx, Duration::from_secs(5), || {
                    again
                        .items
                        .lock()
                        .unwrap()
                        .iter()
                        .any(|item| *item == crate::tray::last_item_name())
                }),
                "the item did not register with the re-claimed watcher"
            );
            // Set once the host's reply is in, a beat after the host lists the item.
            assert!(
                wait_for(&ctx, Duration::from_secs(1), || tray.host_available()),
                "host_available after the registration"
            );
            tray.stop().await;
        });
    })
    .unwrap();
}

#[test]
fn a_changed_pause_state_announces_its_menu_item() {
    let _lock = bus_lock();
    let ctx = glib::MainContext::new();
    ctx.with_thread_default(|| {
        let _watcher = zbus::block_on(claim_watcher());
        let connection = zbus::block_on(zbus::Connection::session()).unwrap();
        let (tx, _rx) = async_channel::unbounded();
        let tray = crate::tray::Tray::new(connection.clone(), tx);
        zbus::block_on(tray.serve());
        assert!(tray.host_available(), "the item did not register");

        // The host's view of a change: the menu item's own properties, announced by a signal.
        let client = zbus::block_on(zbus::Connection::session()).unwrap();
        let rule = zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .interface("com.canonical.dbusmenu")
            .unwrap()
            .member("ItemsPropertiesUpdated")
            .unwrap()
            .build();
        type Updated = Vec<(i32, HashMap<String, zbus::zvariant::OwnedValue>)>;
        type Removed = Vec<(i32, Vec<String>)>;
        let states: std::rc::Rc<std::cell::RefCell<Vec<i32>>> = Default::default();
        let ready = std::rc::Rc::new(std::cell::Cell::new(false));
        {
            let states = states.clone();
            let ready = ready.clone();
            glib::MainContext::ref_thread_default().spawn_local(async move {
                let Ok(mut stream) =
                    zbus::MessageStream::for_match_rule(rule, &client, Some(8)).await
                else {
                    return;
                };
                ready.set(true);
                while let Some(Ok(message)) = futures_lite::StreamExt::next(&mut stream).await {
                    let Ok((updated, removed)): Result<(Updated, Removed), _> =
                        message.body().deserialize()
                    else {
                        continue;
                    };
                    assert!(removed.is_empty(), "a property was removed, not changed");
                    let (id, props) = updated.first().expect("one changed item");
                    assert_eq!(*id, crate::tray::ID_PAUSE);
                    states
                        .borrow_mut()
                        .push(i32::try_from(props["toggle-state"].clone()).unwrap());
                }
            });
        }
        assert!(wait_for(&ctx, Duration::from_secs(5), || ready.get()));

        let settings = memory_settings();
        tray.update(&settings, None, true);
        tray.update(&settings, None, false);
        assert!(
            wait_for(&ctx, Duration::from_secs(5), || states.borrow().len() >= 2),
            "no ItemsPropertiesUpdated for the changed pause state"
        );
        assert_eq!(
            *states.borrow(),
            vec![1, 0],
            "toggle-state 1 then 0 for Pause capture"
        );
        zbus::block_on(tray.stop());
    })
    .unwrap();
}

/// TASK-3.2.4-R3: the panel button's state reaches the bridge once per change, with the paused
/// glyph, the cleaned label and `visible` following `show-in-panel`.
#[test]
fn the_panel_sink_gets_each_changed_state_once() {
    let _lock = bus_lock();
    let ctx = glib::MainContext::new();
    ctx.with_thread_default(|| {
        let connection = zbus::block_on(zbus::Connection::session()).unwrap();
        let (tx, _rx) = async_channel::unbounded();
        let tray = crate::tray::Tray::new(connection, tx);
        let pushed: std::rc::Rc<
            std::cell::RefCell<Vec<coppy_desktop::gnome::popup::PanelIconState>>,
        > = Default::default();
        let sink = pushed.clone();
        tray.set_panel_sink(Some(std::rc::Rc::new(move |state| {
            sink.borrow_mut().push(state)
        })));
        assert_eq!(
            pushed.borrow().len(),
            1,
            "a new sink gets the state at once"
        );
        assert!(
            !pushed.borrow()[0].visible,
            "hidden until show-in-panel is served"
        );
        assert_eq!(pushed.borrow()[0].menu[1], "Pause capture");

        let settings = memory_settings();
        tray.update(&settings, None, false);
        assert_eq!(
            pushed.borrow().len(),
            1,
            "an unchanged state is not pushed again"
        );
        tray.update(&settings, None, true);
        assert_eq!(pushed.borrow().len(), 2);
        let paused = pushed.borrow()[1].clone();
        assert!(paused.paused);
        assert!(paused.icon.ends_with("paused-symbolic"), "{}", paused.icon);

        zbus::block_on(tray.serve());
        assert!(
            pushed.borrow().last().unwrap().visible,
            "serve() shows the button"
        );
        zbus::block_on(tray.stop());
        assert!(!pushed.borrow().last().unwrap().visible, "stop() hides it");

        let count = pushed.borrow().len();
        tray.set_panel_sink(None);
        tray.update(&settings, None, false);
        assert_eq!(pushed.borrow().len(), count, "no sink, no push");
    })
    .unwrap();
}

/// The item leaves the bus while the extension draws the button and comes back when it stops,
/// registering with the host again (TASK-3.2.4-R3).
#[test]
fn the_item_leaves_the_bus_while_the_bridge_button_is_up() {
    let _lock = bus_lock();
    let ctx = glib::MainContext::new();
    ctx.with_thread_default(|| {
        let watcher = zbus::block_on(claim_watcher());
        let connection = zbus::block_on(zbus::Connection::session()).unwrap();
        let dbus = zbus::block_on(zbus::fdo::DBusProxy::new(&connection)).unwrap();
        let (tx, _rx) = async_channel::unbounded();
        let tray = crate::tray::Tray::new(connection.clone(), tx);
        zbus::block_on(tray.serve());
        assert!(tray.host_available(), "the item did not register");
        let owned = || {
            zbus::block_on(
                dbus.name_has_owner(crate::tray::last_item_name().as_str().try_into().unwrap()),
            )
            .unwrap()
        };
        assert!(owned());

        zbus::block_on(tray.use_bridge_button(true));
        assert!(
            !owned(),
            "the item still owns its name beside the extension's button"
        );
        assert!(!tray.host_available());
        // A host that restarts or drops items must not bring it back meanwhile.
        zbus::block_on(tray.serve());
        assert!(!owned(), "serve() re-registered under a bridge button");

        watcher.items.lock().unwrap().clear();
        zbus::block_on(tray.use_bridge_button(false));
        assert!(
            wait_for(&ctx, Duration::from_secs(5), || {
                owned()
                    && watcher
                        .items
                        .lock()
                        .unwrap()
                        .iter()
                        .any(|item| *item == crate::tray::last_item_name())
            }),
            "the item did not come back when the bridge button went"
        );
        assert!(tray.host_available());
        zbus::block_on(tray.stop());
    })
    .unwrap();
}

/// On GNOME the item waits for the bridge: one that takes the button keeps it off the bus for
/// good, and without one the item registers when the hold ends (C-077).
#[test]
fn a_held_item_registers_only_when_no_bridge_took_the_button() {
    let _lock = bus_lock();
    let ctx = glib::MainContext::new();
    ctx.with_thread_default(|| {
        let _watcher = zbus::block_on(claim_watcher());
        let connection = zbus::block_on(zbus::Connection::session()).unwrap();
        let dbus = zbus::block_on(zbus::fdo::DBusProxy::new(&connection)).unwrap();
        let owned = || {
            zbus::block_on(
                dbus.name_has_owner(crate::tray::last_item_name().as_str().try_into().unwrap()),
            )
            .unwrap()
        };

        let (tx, _rx) = async_channel::unbounded();
        let tray = crate::tray::Tray::new(connection.clone(), tx);
        tray.hold_for_bridge();
        zbus::block_on(tray.serve());
        assert!(
            !owned(),
            "the item registered before the bridge was heard from"
        );
        zbus::block_on(tray.use_bridge_button(true));
        zbus::block_on(tray.end_hold());
        assert!(
            !owned(),
            "the hold's end brought the item beside the bridge button"
        );
        zbus::block_on(tray.stop());

        let (tx, _rx) = async_channel::unbounded();
        let tray = crate::tray::Tray::new(connection.clone(), tx);
        tray.hold_for_bridge();
        zbus::block_on(tray.serve());
        zbus::block_on(tray.end_hold());
        assert!(
            wait_for(&ctx, Duration::from_secs(5), owned),
            "with no bridge the item did not register after the hold"
        );
        zbus::block_on(tray.stop());
    })
    .unwrap();
}

#[test]
fn the_paused_glyph_follows_every_capture_off_state() {
    let _lock = bus_lock();
    let ctx = glib::MainContext::new();
    ctx.with_thread_default(|| {
        zbus::block_on(async {
            let _watcher = claim_watcher().await;
            let connection = zbus::Connection::session().await.unwrap();
            let (tx, _rx) = async_channel::unbounded();
            let tray = crate::tray::Tray::new(connection.clone(), tx);
            tray.serve().await;
            let settings = memory_settings();

            let icon = || async { tray_string_property(&connection, "IconName").await };
            let paused = |settings: &gio::Settings, view: BridgeView| {
                crate::application::tray_paused(&view, settings)
            };

            settings.set_boolean("ignore-events", true).unwrap();
            tray.update(&settings, None, paused(&settings, BridgeView::Ok));
            assert_eq!(
                icon().await,
                "io.github.smlblr.Coppy-panel-coppy-paused-symbolic"
            );
            settings.set_boolean("ignore-events", false).unwrap();

            settings
                .set_strv("enabled-types", Vec::<String>::new())
                .unwrap();
            tray.update(&settings, None, paused(&settings, BridgeView::Ok));
            assert!(icon().await.contains("paused"), "no storage group is off");
            settings.reset("enabled-types");

            // The glyph reads the settled bridge view, like the banner (M1).
            tray.update(&settings, None, paused(&settings, BridgeView::Disabled));
            assert!(icon().await.contains("paused"), "the bridge is disabled");

            for (menu_icon, normal) in [
                ("coppy", "io.github.smlblr.Coppy-panel-symbolic"),
                ("clipboard", "edit-paste-symbolic"),
                ("scissors", "edit-cut-symbolic"),
                ("paperclip", "mail-attachment-symbolic"),
            ] {
                settings.set_string("menu-icon", menu_icon).unwrap();
                tray.update(&settings, None, false);
                assert_eq!(icon().await, normal, "{menu_icon}");
                if normal.starts_with("io.github.smlblr.Coppy") {
                    assert!(
                        icon_theme_has(normal),
                        "{normal} resolves under IconThemePath"
                    );
                } else {
                    // A stock Adwaita glyph: the theme ships it, IconThemePath does not.
                    assert!(
                        [
                            "edit-paste-symbolic",
                            "edit-cut-symbolic",
                            "mail-attachment-symbolic"
                        ]
                        .contains(&normal)
                    );
                }
            }
            for paused_name in [
                "io.github.smlblr.Coppy-panel-coppy-paused-symbolic",
                "io.github.smlblr.Coppy-panel-edit-paste-paused-symbolic",
                "io.github.smlblr.Coppy-panel-edit-cut-paused-symbolic",
                "io.github.smlblr.Coppy-panel-mail-attachment-paused-symbolic",
            ] {
                assert!(
                    icon_theme_has(paused_name),
                    "{paused_name} resolves under IconThemePath"
                );
            }
            tray.stop().await;
        });
    })
    .unwrap();
}

#[test]
fn tray_events_come_only_from_the_watcher_owner() {
    let _lock = bus_lock();
    let ctx = glib::MainContext::new();
    ctx.with_thread_default(|| {
        zbus::block_on(async {
            let watcher = claim_watcher().await;
            let connection = zbus::Connection::session().await.unwrap();
            let (tx, rx) = async_channel::unbounded();
            let tray = crate::tray::Tray::new(connection.clone(), tx);
            tray.serve().await;

            // Any other session process: nothing reaches the app.
            let stranger = zbus::Connection::session().await.unwrap();
            activate_item(&stranger, 100, 20).await;
            stranger
                .call_method(
                    Some(crate::tray::last_item_name().as_str()),
                    crate::tray::ITEM_PATH,
                    Some("org.kde.StatusNotifierItem"),
                    "SecondaryActivate",
                    &(0i32, 0i32),
                )
                .await
                .unwrap();
            dbusmenu_event(&stranger, crate::tray::ID_IGNORE_NEXT).await;
            assert!(
                rx.try_recv().is_err(),
                "a stranger's call drove the panel item"
            );

            // The watcher's owner: every event arrives.
            activate_item(&watcher.connection, 100, 20).await;
            assert_eq!(
                rx.recv().await.unwrap(),
                crate::tray::TrayEvent::Activate(100, 20, false)
            );
            watcher
                .connection
                .call_method(
                    Some(crate::tray::last_item_name().as_str()),
                    crate::tray::ITEM_PATH,
                    Some("org.kde.StatusNotifierItem"),
                    "SecondaryActivate",
                    &(0i32, 0i32),
                )
                .await
                .unwrap();
            assert_eq!(
                rx.recv().await.unwrap(),
                crate::tray::TrayEvent::SecondaryActivate
            );
            dbusmenu_event(&watcher.connection, crate::tray::ID_OPEN).await;
            assert_eq!(
                rx.recv().await.unwrap(),
                crate::tray::TrayEvent::Menu(crate::tray::MenuAction::Open(false))
            );
            dbusmenu_event(&watcher.connection, crate::tray::ID_IGNORE_NEXT).await;
            assert_eq!(
                rx.recv().await.unwrap(),
                crate::tray::TrayEvent::Menu(crate::tray::MenuAction::IgnoreNext)
            );
            tray.stop().await;
        });
    })
    .unwrap();
}

/// TASK-3.2.4-R2 criterion 2: an instance that starts while the host still tears down the last
/// one's item gets an item of its own.
#[test]
fn a_restart_with_no_gap_keeps_the_icon() {
    let _lock = bus_lock();
    let ctx = glib::MainContext::new();
    ctx.with_thread_default(|| {
        let watcher = zbus::block_on(claim_watcher());
        let first_conn = zbus::block_on(zbus::Connection::session()).unwrap();
        let (tx, _rx) = async_channel::unbounded();
        let first = crate::tray::Tray::new(first_conn.clone(), tx);
        run_on(&ctx, first.serve());
        let first_name = crate::tray::last_item_name();
        assert!(watcher.items.lock().unwrap().contains(&first_name));

        // The old instance exits; the new one registers at once, inside the host's grace.
        zbus::block_on(first_conn.close()).unwrap();
        watcher.vanish(&first_name);
        let second_conn = zbus::block_on(zbus::Connection::session()).unwrap();
        let (tx, _rx) = async_channel::unbounded();
        let second = crate::tray::Tray::new(second_conn.clone(), tx);
        run_on(&ctx, second.serve());
        let second_name = crate::tray::last_item_name();

        wait_for(&ctx, Duration::from_secs(1), || false);
        // A host lists a name once however often it registers (`serve` and the watch both do).
        let mut listed = watcher.items.lock().unwrap().clone();
        listed.dedup();
        assert_eq!(
            listed,
            vec![second_name],
            "the new instance's item must outlive the old one's grace"
        );
        run_on(&ctx, second.stop());
    })
    .unwrap();
}

/// TASK-3.2.4-R2 criterion 3: an item the host drops registers again.
#[test]
fn an_item_the_host_drops_registers_again() {
    let _lock = bus_lock();
    let ctx = glib::MainContext::new();
    ctx.with_thread_default(|| {
        let watcher = zbus::block_on(claim_watcher());
        let connection = zbus::block_on(zbus::Connection::session()).unwrap();
        let (tx, _rx) = async_channel::unbounded();
        let tray = crate::tray::Tray::new(connection, tx);
        run_on(&ctx, tray.serve());
        let name = crate::tray::last_item_name();
        run_on(&ctx, watcher.unregister(&name));
        assert!(
            wait_for(&ctx, Duration::from_secs(1), || {
                watcher.items.lock().unwrap().contains(&name)
            }),
            "the dropped item did not register again"
        );
        // Set once the host's reply is in, a beat after the host lists the item.
        assert!(
            wait_for(&ctx, Duration::from_secs(1), || tray.host_available()),
            "host_available after the registration"
        );

        // A peer that is not the watcher's owner forges the signal: no re-registration.
        let stranger = zbus::block_on(zbus::Connection::session()).unwrap();
        // Past the re-registration interval, so only the sender check can hold it back.
        wait_for(&ctx, Duration::from_millis(1100), || false);
        watcher.items.lock().unwrap().clear();
        let forged =
            zbus::object_server::SignalEmitter::new(&stranger, "/StatusNotifierWatcher").unwrap();
        run_on(
            &ctx,
            FakeStatusNotifierWatcher::status_notifier_item_unregistered(&forged, &name),
        )
        .unwrap();
        wait_for(&ctx, Duration::from_millis(1500), || false);
        assert!(
            watcher.items.lock().unwrap().is_empty(),
            "a forged signal re-registered the item"
        );

        // A host that drops the item five times in a row gets about one registration a second.
        for _ in 0..5 {
            run_on(&ctx, watcher.unregister(&name));
        }
        wait_for(&ctx, Duration::from_millis(1500), || false);
        let registrations = watcher
            .items
            .lock()
            .unwrap()
            .iter()
            .filter(|item| **item == name)
            .count();
        assert!(
            (1..=3).contains(&registrations),
            "{registrations} registrations in 1.5 s"
        );
        run_on(&ctx, tray.stop());
    })
    .unwrap();
}

/// TASK-3.2.4-R2 criterion 4: a process that took the free watcher name drives the item, but
/// only gnome-shell (the bridge's owner) may hand the popup a paste target.
#[test]
fn only_the_shell_as_host_hands_over_a_paste_target() {
    let _lock = bus_lock();
    let ctx = glib::MainContext::new();
    ctx.with_thread_default(|| {
        zbus::block_on(async {
            let watcher = claim_watcher().await;
            let shell = zbus::Connection::session().await.unwrap();
            let connection = zbus::Connection::session().await.unwrap();
            let (tx, rx) = async_channel::unbounded();
            let tray = crate::tray::Tray::new(connection.clone(), tx);
            tray.serve().await;
            let unique = |conn: &zbus::Connection| {
                zbus::names::OwnedUniqueName::try_from(conn.unique_name().unwrap().to_string())
                    .unwrap()
                    .into_inner()
            };

            // The bridge is another connection: the watcher owner is a stranger.
            tray.set_bridge_owner(Some(unique(&shell)));
            activate_item(&watcher.connection, 1, 1).await;
            assert_eq!(
                rx.recv().await.unwrap(),
                crate::tray::TrayEvent::Activate(1, 1, false)
            );
            dbusmenu_event(&watcher.connection, crate::tray::ID_OPEN).await;
            assert_eq!(
                rx.recv().await.unwrap(),
                crate::tray::TrayEvent::Menu(crate::tray::MenuAction::Open(false))
            );

            // The watcher and the bridge share gnome-shell's connection, as on Ubuntu.
            tray.set_bridge_owner(Some(unique(&watcher.connection)));
            activate_item(&watcher.connection, 100, 20).await;
            assert_eq!(
                rx.recv().await.unwrap(),
                crate::tray::TrayEvent::Activate(100, 20, true)
            );
            dbusmenu_event(&watcher.connection, crate::tray::ID_OPEN).await;
            assert_eq!(
                rx.recv().await.unwrap(),
                crate::tray::TrayEvent::Menu(crate::tray::MenuAction::Open(true))
            );
            tray.stop().await;
        });
    })
    .unwrap();
}

/// ADR-018 on KDE: the click comes from plasmashell, and the watcher is another process (C-115).
#[test]
fn on_plasma_only_plasmashell_drives_the_item() {
    let _lock = bus_lock();
    let ctx = glib::MainContext::new();
    ctx.with_thread_default(|| {
        zbus::block_on(async {
            let watcher = claim_watcher().await;
            let connection = zbus::Connection::session().await.unwrap();
            let (tx, rx) = async_channel::unbounded();
            let tray = crate::tray::Tray::for_host(connection.clone(), tx, true);
            tray.serve().await;
            assert!(tray.host_available());

            // Nobody owns the name yet, then plasmashell does.
            activate_item(&watcher.connection, 1, 1).await;
            let plasmashell = zbus::Connection::session().await.unwrap();
            plasmashell
                .request_name("org.kde.plasmashell")
                .await
                .unwrap();
            let stranger = zbus::Connection::session().await.unwrap();
            for other in [&watcher.connection, &stranger] {
                activate_item(other, 1, 1).await;
                dbusmenu_event(other, crate::tray::ID_QUIT).await;
            }
            assert!(rx.is_empty(), "a stranger drove the item");

            activate_item(&plasmashell, 100, 20).await;
            assert_eq!(
                rx.recv().await.unwrap(),
                crate::tray::TrayEvent::Activate(100, 20, true)
            );
            dbusmenu_event(&plasmashell, crate::tray::ID_OPEN).await;
            assert_eq!(
                rx.recv().await.unwrap(),
                crate::tray::TrayEvent::Menu(crate::tray::MenuAction::Open(true))
            );
            tray.stop().await;
        });
    })
    .unwrap();
}

#[test]
fn ignore_next_copy_from_the_menu_skips_one_copy() {
    let _lock = bus_lock();
    let ctx = glib::MainContext::new();
    ctx.with_thread_default(|| {
        let watcher = zbus::block_on(claim_watcher());
        let rig = app1_rig(&ctx, |_| {});
        let tray = rig.app.tray_handle().expect("the app keeps its tray");
        run_on(&ctx, tray.serve());
        assert!(tray.host_available());

        // ADR-018: a stranger's Event changes nothing.
        let stranger = zbus::block_on(zbus::Connection::session()).unwrap();
        run_on(&ctx, dbusmenu_event(&stranger, crate::tray::ID_IGNORE_NEXT));
        // Give the app's event loop a turn: a stranger's event must leave the keys alone.
        wait_for(&ctx, Duration::from_millis(200), || false);
        assert!(!rig.gsettings.boolean("ignore-events"));
        assert!(!rig.gsettings.boolean("ignore-only-next-event"));

        // The watcher's owner: *Ignore next copy* sets the pair the capture path clears.
        run_on(
            &ctx,
            dbusmenu_event(&watcher.connection, crate::tray::ID_IGNORE_NEXT),
        );
        assert!(
            wait_for(&ctx, Duration::from_secs(2), || {
                rig.gsettings.boolean("ignore-events")
                    && rig.gsettings.boolean("ignore-only-next-event")
            }),
            "the menu's *Ignore next copy* did not set both keys"
        );

        rig.fake_bridge
            .data
            .lock()
            .unwrap()
            .insert("text/plain".to_string(), b"kept".to_vec());
        // The first copy is skipped and the pair cleared; the second is stored.
        assert!(
            emit_until(&ctx, &rig.fake_conn, 1, &["text/plain"], || {
                !rig.gsettings.boolean("ignore-events")
                    && !rig.gsettings.boolean("ignore-only-next-event")
            }),
            "the first copy did not use up the ignore pair"
        );
        assert!(
            wait_for(&ctx, Duration::from_secs(2), || {
                rig.store.load_items(false).unwrap().is_empty()
            }),
            "the first copy was stored although it was meant to be skipped"
        );
        assert!(
            emit_until(&ctx, &rig.fake_conn, 2, &["text/plain"], || {
                rig.store.load_items(false).unwrap().len() == 1
            }),
            "the second copy was not stored"
        );
        assert!(!rig.gsettings.boolean("ignore-events"));
        assert!(!rig.gsettings.boolean("ignore-only-next-event"));
        run_on(&ctx, tray.stop());
        zbus::block_on(watcher.connection.release_name(
            zbus::names::WellKnownName::try_from(crate::tray::WATCHER_NAME).unwrap(),
        ))
        .unwrap();
    })
    .unwrap();
}

/// TASK-3.2.1-R1: the notification's gate (a new, external item) and its withdrawal once the
/// item it named is gone (Clear, Clear all, Delete).
#[test]
fn the_copied_notification_follows_its_gate_and_is_withdrawn() {
    let _lock = bus_lock();
    let ctx = glib::MainContext::new();
    ctx.with_thread_default(|| {
        let rig = app1_rig(&ctx, |_| {});
        let sent = || crate::notify::COPIED_SENT.with(|sent| sent.borrow().clone());
        let withdrawn = || crate::notify::WITHDRAWN.with(std::cell::Cell::get);
        let count = || rig.store.load_items(false).unwrap().len();
        let emit = |serial: u64, bytes: &[u8], expected: usize| {
            rig.fake_bridge
                .data
                .lock()
                .unwrap()
                .insert("text/plain".to_string(), bytes.to_vec());
            emit_until(&ctx, &rig.fake_conn, serial, &["text/plain"], || {
                count() >= expected
            })
        };

        // notifications off (the default): a new item sends nothing.
        assert!(!rig.gsettings.boolean("notifications"));
        assert!(emit(1, b"first", 1));
        wait_for(&ctx, Duration::from_millis(300), || false);
        assert!(
            sent().is_empty(),
            "a notification went out with the key off"
        );

        rig.gsettings.set_boolean("notifications", true).unwrap();
        assert!(emit(2, b"second", 2));
        assert!(
            wait_for(&ctx, Duration::from_secs(2), || sent().len() == 1),
            "a new external item sent no notification"
        );
        assert_eq!(sent(), vec!["second".to_string()]);

        // The same copy again merges into one item: no second notification.
        assert!(emit(3, b"second", 2));
        wait_for(&ctx, Duration::from_millis(300), || false);
        assert_eq!(sent().len(), 1, "a merge notified again");

        // An echo from Coppy itself never notifies.
        rig.fake_bridge
            .data
            .lock()
            .unwrap()
            .insert("text/plain".to_string(), b"echo".to_vec());
        for _ in 0..5 {
            zbus::block_on(emit_selection_changed(
                &rig.fake_conn,
                4,
                "clipboard",
                &["text/plain"],
                "test-app",
                "test-app",
                true,
            ));
            if wait_for(&ctx, Duration::from_secs(1), || count() >= 3) {
                break;
            }
        }
        assert_eq!(count(), 3, "the echo was not stored");
        wait_for(&ctx, Duration::from_millis(300), || false);
        assert_eq!(sent().len(), 1, "an echo notified");

        // Clear takes the notification away with the history it named.
        let withdrawn_before = withdrawn();
        run_on(&ctx, rig.handler.clear(false)).expect("Clear");
        assert!(
            wait_for(&ctx, Duration::from_secs(2), || withdrawn()
                > withdrawn_before),
            "Clear left the Copied notification on the desktop"
        );
    })
    .unwrap();
}

/// TASK-3.2.1-R1: `ignore-events`, the ignore lists, the two in-popup shortcut keys and `pin-to`
/// all apply at the next capture without a restart.
#[test]
fn every_ignore_and_shortcut_key_applies_at_the_next_capture() {
    let _lock = bus_lock();
    let ctx = glib::MainContext::new();
    ctx.with_thread_default(|| {
        let rig = app1_rig(&ctx, |_| {});
        let count = || rig.store.load_items(false).unwrap().len();
        let emit = |serial: u64, mime: &str, bytes: &[u8]| {
            rig.fake_bridge
                .data
                .lock()
                .unwrap()
                .insert(mime.to_string(), bytes.to_vec());
            zbus::block_on(emit_selection_changed(
                &rig.fake_conn,
                serial,
                "clipboard",
                &[mime],
                "test-app",
                "test-app",
                false,
            ));
        };

        rig.gsettings.set_boolean("ignore-events", true).unwrap();
        emit(1, "text/plain", b"while-paused");
        wait_for(&ctx, Duration::from_millis(300), || false);
        assert_eq!(count(), 0, "ignore-events did not stop the next capture");
        rig.gsettings.set_boolean("ignore-events", false).unwrap();

        rig.gsettings
            .set_strv("ignored-types", ["text/plain"])
            .unwrap();
        emit(2, "text/plain", b"ignored-type");
        wait_for(&ctx, Duration::from_millis(300), || false);
        assert_eq!(count(), 0, "ignored-types did not stop the next capture");
        rig.gsettings
            .set_strv("ignored-types", Vec::<String>::new())
            .unwrap();

        rig.gsettings
            .set_strv("ignored-apps", ["test-app"])
            .unwrap();
        emit(3, "text/plain", b"ignored-app");
        wait_for(&ctx, Duration::from_millis(300), || false);
        assert_eq!(count(), 0, "ignored-apps did not stop the next capture");
        rig.gsettings
            .set_strv("ignored-apps", ["other-app"])
            .unwrap();
        rig.gsettings
            .set_boolean("ignore-all-apps-except-listed", true)
            .unwrap();
        emit(4, "text/plain", b"not-listed");
        wait_for(&ctx, Duration::from_millis(300), || false);
        assert_eq!(
            count(),
            0,
            "ignore-all-apps-except-listed did not stop the next capture"
        );
        rig.gsettings
            .set_boolean("ignore-all-apps-except-listed", false)
            .unwrap();
        rig.gsettings
            .set_strv("ignored-apps", Vec::<String>::new())
            .unwrap();

        emit(5, "text/plain", b"stored");
        assert!(wait_for(&ctx, Duration::from_secs(2), || count() == 1));

        // delete-shortcut and toggle-preview-shortcut free their letters like pin-shortcut does.
        rig.gsettings
            .set_string("delete-shortcut", "<Alt>d")
            .unwrap();
        assert!(
            !rig.app.settings_reader().read_pin_alphabet().contains(&'d'),
            "delete-shortcut did not remove its key from the pin alphabet"
        );
        rig.gsettings
            .set_string("toggle-preview-shortcut", "<Alt>e")
            .unwrap();
        assert!(
            !rig.app.settings_reader().read_pin_alphabet().contains(&'e'),
            "toggle-preview-shortcut did not remove its key from the pin alphabet"
        );

        // pin-to sends a pinned item to the bottom of the list.
        rig.gsettings.set_string("pin-to", "bottom").unwrap();
        let id = rig.store.load_items(false).unwrap()[0].id;
        let worker = rig.app.active_worker().borrow().clone().unwrap();
        worker.pin_blocking(id).unwrap();
        assert!(
            wait_for(&ctx, Duration::from_secs(2), || {
                rig.app
                    .latest_snapshot()
                    .borrow()
                    .as_ref()
                    .and_then(|snapshot| snapshot.rows.last())
                    .is_some_and(|row| row.pin.is_some())
            }),
            "pin-to=bottom did not move the pinned item to the bottom"
        );
    })
    .unwrap();
}

/// TASK-3.2.1-R1: `show-in-panel` off unregisters the item while the app runs.
#[test]
fn show_in_panel_off_unregisters_the_item() {
    let _lock = bus_lock();
    let ctx = glib::MainContext::new();
    ctx.with_thread_default(|| {
        let _watcher = zbus::block_on(claim_watcher());
        let rig = app1_rig(&ctx, |_| {});
        let tray = rig.app.tray_handle().expect("the app keeps its tray");
        run_on(&ctx, tray.serve());
        assert!(tray.host_available());
        rig.gsettings.set_boolean("show-in-panel", false).unwrap();
        assert!(
            wait_for(&ctx, Duration::from_secs(2), || !tray.host_available()),
            "show-in-panel=false left the icon registered"
        );
        rig.gsettings.set_boolean("show-in-panel", true).unwrap();
        assert!(
            wait_for(&ctx, Duration::from_secs(2), || tray.host_available()),
            "show-in-panel=true did not register the item again"
        );
        run_on(&ctx, tray.stop());
    })
    .unwrap();
}

// ---------- App1 handler: TASK-3.1.2-R1 ----------

/// One app with the fake bridge up, `App1` drained and the store open (the TASK-3.1.2 tests'
/// set-up, shared by the revision's tests).
struct App1Rig {
    _temp: tempfile::TempDir,
    data_dir: std::path::PathBuf,
    fake_conn: zbus::Connection,
    fake_bridge: FakeBridge,
    gsettings: gio::Settings,
    app: CoppyApp,
    handler: crate::app1_handler::App1RequestHandler,
    store: Store,
}

fn app1_rig(ctx: &glib::MainContext, seed: impl FnOnce(&std::path::Path)) -> App1Rig {
    let (fake_conn, fake_bridge) = zbus::block_on(setup_fake_bridge());
    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("coppy");
    seed(&data_dir);
    let gsettings = memory_settings();
    let reader = std::rc::Rc::new(CaptureSettingsReader::new(gsettings.clone()));
    let app_conn = zbus::block_on(zbus::Connection::session()).unwrap();
    let app = CoppyApp::new_with_config(app_conn, Some(data_dir.clone()), reader, None);
    app.start_bridge_tracking();
    let (handler, rx) = crate::app1_handler::app1_channel();
    app.serve_app1(rx);
    assert!(wait_for(ctx, Duration::from_secs(5), || {
        matches!(*app.bridge_state().borrow(), BridgeState::Ok { .. })
    }));
    let mut store = None;
    assert!(
        wait_for(ctx, Duration::from_secs(5), || {
            if store.is_none() {
                store = Store::open_in_shared(&data_dir).ok();
            }
            store.is_some()
        }),
        "history store failed to open in shared mode"
    );
    App1Rig {
        _temp: temp,
        data_dir,
        fake_conn,
        fake_bridge,
        gsettings,
        app,
        handler,
        store: store.unwrap(),
    }
}

fn seed_blob_image(data_dir: &std::path::Path, bytes: usize) {
    use coppy_core::clock::SystemClock;
    use coppy_core::content::{Content, NewItem};
    use coppy_core::order::{PinTo, SortBy};
    use coppy_core::store::{History, HistorySettings};
    let mut history = History::open(
        data_dir,
        SystemClock,
        HistorySettings {
            history_size: 200,
            max_bytes: 1024 * 1_048_576,
            sort_by: SortBy::LastCopiedAt,
            pin_to: PinTo::Top,
        },
    )
    .unwrap();
    history
        .add(NewItem {
            application: None,
            first_copied_at: 1,
            last_copied_at: 1,
            number_of_copies: 1,
            pin: None,
            title: "big".to_string(),
            title_is_alias: false,
            contents: vec![Content {
                mime_type: "image/png".to_string(),
                bytes: vec![0xAB; bytes],
            }],
        })
        .unwrap();
}

#[test]
fn app1_read_content_refuses_a_read_only_fd_on_the_wire() {
    let _lock = bus_lock();
    // No drain: a refused fd must never reach the handler, and one that does fails fast.
    let (handler, rx) = crate::app1_handler::app1_channel();
    drop(rx);
    let server = zbus::block_on(zbus::Connection::session()).unwrap();
    zbus::block_on(coppy_core::app1::serve(&server, || (), handler)).unwrap();
    let client = zbus::block_on(zbus::Connection::session()).unwrap();
    let call = |fd: std::os::fd::OwnedFd| -> String {
        let body = (
            1u32,
            "text/plain".to_string(),
            zbus::zvariant::OwnedFd::from(fd),
        );
        match zbus::block_on(client.call_method(
            Some(coppy_core::app1::BUS_NAME),
            coppy_core::app1::OBJECT_PATH,
            Some(coppy_core::app1::INTERFACE),
            "ReadContent",
            &body,
        )) {
            Err(zbus::Error::MethodError(name, _, _)) => name.as_str().to_string(),
            other => panic!("ReadContent answered {other:?}"),
        }
    };
    let (read_end, _write_end) = std::io::pipe().unwrap();
    assert_eq!(
        call(read_end.into()),
        "io.github.smlblr.Coppy.Error.InvalidArgument"
    );
    let temp = tempfile::NamedTempFile::new().unwrap();
    let read_only = std::fs::File::open(temp.path()).unwrap();
    assert_eq!(
        call(read_only.into()),
        "io.github.smlblr.Coppy.Error.InvalidArgument"
    );
    zbus::block_on(server.release_name(coppy_core::app1::BUS_NAME)).unwrap();
}

#[test]
fn app1_read_content_runs_four_streams_and_ends_stalled_ones() {
    let _lock = bus_lock();
    let ctx = glib::MainContext::new();
    ctx.with_thread_default(|| {
        // Over the 64 KiB pipe buffer, so a caller that never reads stalls the writer.
        let rig = app1_rig(&ctx, |dir| seed_blob_image(dir, 300 * 1024));
        let worker = rig.app.active_worker().borrow().clone().unwrap();
        let id = rig.store.load_items(false).unwrap()[0].id;
        worker.pin_blocking(id).unwrap();
        worker.unpin_blocking(id).unwrap();
        let _ = views_by_number(&ctx, &rig.app, &rig.handler, 1);

        let mut unread = Vec::new();
        let mut streams = Vec::new();
        let started = std::time::Instant::now();
        for _ in 0..4 {
            let (read_end, write_end) = std::io::pipe().unwrap();
            unread.push(read_end);
            let file = std::fs::File::from(std::os::fd::OwnedFd::from(write_end));
            let call = rig.handler.read_content(1, "image/png".to_string(), file);
            streams.push(thread::spawn(move || zbus::block_on(call)));
        }
        assert!(
            wait_for(&ctx, Duration::from_secs(5), || {
                crate::app1_handler::active_streams() == 4
            }),
            "four streams did not start"
        );
        let (read_end, write_end) = std::io::pipe().unwrap();
        unread.push(read_end);
        let fifth = run_on(
            &ctx,
            rig.handler.read_content(
                1,
                "image/png".to_string(),
                std::fs::File::from(std::os::fd::OwnedFd::from(write_end)),
            ),
        );
        assert!(
            matches!(fifth, Err(coppy_core::app1::App1Error::InvalidArgument(_))),
            "the fifth stream was not refused as busy: {fifth:?}"
        );

        assert!(
            wait_for(&ctx, Duration::from_secs(10), || streams
                .iter()
                .all(thread::JoinHandle::is_finished)),
            "a stalled stream outlived the deadline"
        );
        assert!(started.elapsed() >= Duration::from_secs(2));
        for stream in streams {
            assert!(
                stream.join().unwrap().is_err(),
                "a stalled stream succeeded"
            );
        }
        assert!(
            wait_for(&ctx, Duration::from_secs(2), || {
                crate::app1_handler::active_streams() == 0
            }),
            "the stream slots were not released after the replies"
        );
        drop(unread);
    })
    .unwrap();
}

/// TASK-3.1.2-R2: `ReadContent` must not turn the caller's shared file description
/// non-blocking (a third-party caller may pass stdout or a pipe it keeps using).
#[test]
fn app1_read_content_leaves_the_callers_fd_flags_alone() {
    let _lock = bus_lock();
    let ctx = glib::MainContext::new();
    ctx.with_thread_default(|| {
        let rig = app1_rig(&ctx, |_| {});
        seed_copy(
            &ctx,
            &rig.fake_conn,
            &rig.fake_bridge,
            &rig.store,
            1,
            "text/plain",
            b"fd-flags".to_vec(),
        );
        let _ = views_by_number(&ctx, &rig.app, &rig.handler, 1);

        let (mut read_end, write_end) = std::io::pipe().unwrap();
        let file = std::fs::File::from(std::os::fd::OwnedFd::from(write_end));
        let observer = file.try_clone().unwrap();
        let before = rustix::fs::fcntl_getfl(&observer).unwrap();
        let drain = thread::spawn(move || {
            let mut bytes = Vec::new();
            std::io::Read::read_to_end(&mut read_end, &mut bytes).unwrap();
            bytes
        });
        let written = run_on(
            &ctx,
            rig.handler.read_content(1, "text/plain".to_string(), file),
        )
        .unwrap();
        let after = rustix::fs::fcntl_getfl(&observer).unwrap();
        assert_eq!(after, before, "ReadContent changed the caller's fd flags");
        assert!(
            !after.contains(rustix::fs::OFlags::NONBLOCK),
            "ReadContent left the caller's fd non-blocking"
        );
        // The observer is another copy of the pipe's write end; the drain sees EOF only once
        // every copy is closed.
        drop(observer);
        let bytes = drain.join().unwrap();
        assert_eq!(written, 8);
        assert_eq!(bytes, b"fd-flags");
    })
    .unwrap();
}

/// The real handler, not the contract's stand-in: a number outside the history is `NotFound`, a
/// type the item does not hold is `NoSuchType`, and neither writes a byte (M3 gate review).
#[test]
fn app1_read_content_names_a_missing_item_and_a_missing_type() {
    let _lock = bus_lock();
    let ctx = glib::MainContext::new();
    ctx.with_thread_default(|| {
        let rig = app1_rig(&ctx, |_| {});
        seed_copy(
            &ctx,
            &rig.fake_conn,
            &rig.fake_bridge,
            &rig.store,
            1,
            "text/plain",
            b"only text".to_vec(),
        );
        let _ = views_by_number(&ctx, &rig.app, &rig.handler, 1);
        let mut readers = Vec::new();
        let mut read = |number: u32, mime: &str| {
            let (read_end, write_end) = std::io::pipe().unwrap();
            readers.push(read_end);
            run_on(
                &ctx,
                rig.handler.read_content(
                    number,
                    mime.to_string(),
                    std::fs::File::from(std::os::fd::OwnedFd::from(write_end)),
                ),
            )
        };
        for number in [0, 2, u32::MAX] {
            assert!(
                matches!(
                    read(number, "text/plain"),
                    Err(coppy_core::app1::App1Error::NotFound(_))
                ),
                "number {number}"
            );
        }
        assert!(matches!(
            read(1, "image/png"),
            Err(coppy_core::app1::App1Error::NoSuchType(_))
        ));
        assert_eq!(read(1, "text/plain").unwrap(), 9);
    })
    .unwrap();
}

#[test]
fn app1_get_selected_mirrors_the_closed_popups_first_unpinned_row() {
    let _lock = bus_lock();
    let ctx = glib::MainContext::new();
    ctx.with_thread_default(|| {
        let rig = app1_rig(&ctx, |_| {});
        assert!(
            matches!(
                run_on(&ctx, rig.handler.get(0, true)),
                Err(coppy_core::app1::App1Error::NotFound(_))
            ),
            "an empty history must answer NotFound"
        );
        for (serial, text) in [(1, "pinned"), (2, "older"), (3, "newest")] {
            seed_copy(
                &ctx,
                &rig.fake_conn,
                &rig.fake_bridge,
                &rig.store,
                serial,
                "text/plain",
                text.as_bytes().to_vec(),
            );
        }
        let worker = rig.app.active_worker().borrow().clone().unwrap();
        let pinned = rig
            .store
            .load_items(false)
            .unwrap()
            .into_iter()
            .find(|item| item.title == "pinned")
            .unwrap();
        worker.pin_blocking(pinned.id).unwrap();
        let views = views_by_number(&ctx, &rig.app, &rig.handler, 3);
        assert_eq!(views[0].1.title, "pinned", "pins sit on top");
        let selected = run_on(&ctx, rig.handler.get(0, true)).unwrap();
        assert_eq!(selected.title, views[1].1.title);
        assert_eq!(selected.title, "newest");
    })
    .unwrap();
}

#[test]
fn app1_clear_leaves_the_clipboard_alone_when_asked_and_removes_set_aside_data() {
    let _lock = bus_lock();
    let ctx = glib::MainContext::new();
    ctx.with_thread_default(|| {
        let rig = app1_rig(&ctx, |_| {});
        seed_copy(
            &ctx,
            &rig.fake_conn,
            &rig.fake_bridge,
            &rig.store,
            1,
            "text/plain",
            b"item".to_vec(),
        );
        assert!(!rig.gsettings.boolean("clear-system-clipboard"));
        let writes_before = rig.fake_bridge.script.lock().unwrap().writes.len();
        run_on(&ctx, rig.handler.clear(false)).unwrap();
        assert_eq!(
            rig.fake_bridge.script.lock().unwrap().writes.len(),
            writes_before,
            "Clear(false) wrote the selection with clear-system-clipboard off"
        );

        let set_aside_db = rig.data_dir.join("history.sqlite3.corrupt-2026-10-18");
        let set_aside_blobs = rig.data_dir.join("blobs.corrupt-2026-10-18");
        std::fs::write(&set_aside_db, b"old").unwrap();
        std::fs::create_dir_all(&set_aside_blobs).unwrap();
        std::fs::write(set_aside_blobs.join("ab"), b"old").unwrap();
        run_on(&ctx, rig.handler.clear(true)).unwrap();
        assert!(
            !set_aside_db.exists(),
            "Clear(true) kept the set-aside database"
        );
        assert!(
            !set_aside_blobs.exists(),
            "Clear(true) kept the set-aside blob directory"
        );
    })
    .unwrap();
}
