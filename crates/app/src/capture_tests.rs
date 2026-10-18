//! App-level integration tests for capture: paused state and log redaction (TASK-1.3.2).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::thread;
use std::time::Duration;

use gtk4::gio;
use gtk4::glib;
use linuxxy_core::store::Store;
use linuxxy_desktop::BridgeState;
use linuxxy_desktop::gnome::{BRIDGE_BUS_NAME, BRIDGE_OBJECT_PATH, SHELL_BUS_NAME};
use zbus::interface;

use crate::application::{LinuxxyApp, PauseKind, is_gnome, pause_kind, should_forward};
use crate::capture_settings::CaptureSettingsReader;
use crate::settings;

static BUS_LOCK: Mutex<()> = Mutex::new(());

fn bus_lock() -> MutexGuard<'static, ()> {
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
struct FakeBridge {
    data: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    fail_mime: Arc<Mutex<Option<String>>>,
}

#[interface(name = "io.github.smlblr.Linuxxy.GnomeBridge1")]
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
}

async fn setup_fake_bridge() -> (zbus::Connection, FakeBridge) {
    let bridge = FakeBridge {
        data: Arc::new(Mutex::new(HashMap::new())),
        fail_mime: Arc::new(Mutex::new(None)),
    };
    let conn = zbus::connection::Builder::session()
        .unwrap()
        .serve_at(BRIDGE_OBJECT_PATH, bridge.clone())
        .unwrap()
        .build()
        .await
        .unwrap();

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
    from_linuxxy: bool,
) {
    let mimes: Vec<String> = mime_types.iter().map(|s| s.to_string()).collect();
    let body = (serial, selection, mimes, app_id, wm_class, from_linuxxy);
    conn.emit_signal(
        None::<&str>,
        BRIDGE_OBJECT_PATH,
        "io.github.smlblr.Linuxxy.GnomeBridge1",
        "SelectionChanged",
        &body,
    )
    .await
    .unwrap();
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
    use linuxxy_core::capture::{CaptureOutcome, ReadError, SelectionReader, on_selection_changed};
    use linuxxy_core::clock::SystemClock;
    use linuxxy_core::order::{PinTo, SortBy};
    use linuxxy_core::rules::{Selection, SelectionEvent};
    use linuxxy_core::store::{History, HistorySettings};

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
        from_linuxxy: false,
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
        let data_dir = temp.path().join("linuxxy");
        let settings = memory_settings();
        let reader = std::rc::Rc::new(CaptureSettingsReader::new(settings));

        let app_conn = zbus::block_on(zbus::Connection::session()).unwrap();
        let app = LinuxxyApp::new_with_config(app_conn, Some(data_dir.clone()), reader, None);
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
        zbus::block_on(emit_selection_changed(
            &fake_conn,
            1,
            "clipboard",
            &["text/plain"],
            "test-app",
            "test-app",
            false,
        ));

        assert!(
            wait_for(&ctx, Duration::from_secs(5), || {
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
        let data_dir = temp.path().join("linuxxy");
        let settings = memory_settings();
        let reader = std::rc::Rc::new(CaptureSettingsReader::new(settings));

        let app_conn = zbus::block_on(zbus::Connection::session()).unwrap();
        let app = LinuxxyApp::new_with_config(app_conn, Some(data_dir.clone()), reader, None);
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
        zbus::block_on(emit_selection_changed(
            &fake_conn,
            10,
            "clipboard",
            &["UTF8_STRING"],
            "test-app",
            "test-app",
            false,
        ));

        if !wait_for(&ctx, Duration::from_secs(5), || {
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
    use linuxxy_core::rules::{Selection, SelectionEvent};
    let mut event = SelectionEvent {
        serial: 1,
        selection: Selection::Clipboard,
        mime_types: Vec::new(),
        app_id: String::new(),
        wm_class: String::new(),
        from_linuxxy: false,
    };
    assert!(!should_forward(&event));
    event.mime_types.push("text/plain".into());
    assert!(should_forward(&event));
}
