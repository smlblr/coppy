//! `coppy-desktop` capture integration tests against a fake `GnomeBridge1` on the private bus (TASK-1.3.2).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use coppy_core::capture::{CaptureOutcome, MAX_TYPE_BYTES, Stale};
use coppy_core::content::Group;
use coppy_core::order::{PinTo, SortBy};
use coppy_core::rules::{CaptureSettings, IgnoreRegexps, Selection, SelectionEvent, SkipReason};
use coppy_core::store::{HistorySettings, Store};
use coppy_desktop::gnome::capture::{
    DrainError, DrainOutcome, READ_STALL, drain_pipe, start_capture_worker,
    subscribe_selection_changed,
};
use coppy_desktop::gnome::{self, BRIDGE_BUS_NAME, BRIDGE_OBJECT_PATH, SHELL_BUS_NAME};
use zbus::interface;

static BUS_LOCK: Mutex<()> = Mutex::new(());

fn bus_lock() -> MutexGuard<'static, ()> {
    let guard = BUS_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    zbus::block_on(async {
        let connection = zbus::Connection::session().await.unwrap();
        let dbus = zbus::fdo::DBusProxy::new(&connection).await.unwrap();
        for _ in 0..200 {
            let mut taken = false;
            for name in [gnome::BRIDGE_BUS_NAME, gnome::SHELL_BUS_NAME] {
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
    Stale,
    Failed(String),
}

#[derive(Clone)]
enum ReadBehavior {
    Bytes(Vec<u8>),
    Stale,
    Error(String),
    NeverCloseFd,
    OverCap,
}

struct FakeBridgeState {
    calls: Vec<(u64, String)>,
    behavior_map: HashMap<(u64, String), ReadBehavior>,
    default_behavior: ReadBehavior,
    held_fds: Vec<zbus::zvariant::OwnedFd>,
}

impl FakeBridgeState {
    fn new(default_behavior: ReadBehavior) -> Self {
        Self {
            calls: Vec::new(),
            behavior_map: HashMap::new(),
            default_behavior,
            held_fds: Vec::new(),
        }
    }
}

#[derive(Clone)]
struct FakeBridge {
    state: Arc<Mutex<FakeBridgeState>>,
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
        serial: u64,
        mime_type: String,
        fd: zbus::zvariant::OwnedFd,
    ) -> Result<u64, BridgeError> {
        let behavior = {
            let mut state = self.state.lock().unwrap();
            state.calls.push((serial, mime_type.clone()));
            state
                .behavior_map
                .get(&(serial, mime_type.clone()))
                .cloned()
                .unwrap_or_else(|| state.default_behavior.clone())
        };

        match behavior {
            ReadBehavior::Bytes(bytes) => {
                let mut written = 0;
                while written < bytes.len() {
                    match rustix::io::write(&fd, &bytes[written..]) {
                        Ok(n) => written += n,
                        Err(rustix::io::Errno::INTR) => continue,
                        Err(rustix::io::Errno::PIPE) => break,
                        Err(e) => return Err(BridgeError::Failed(e.to_string())),
                    }
                }
                drop(fd);
                Ok(written as u64)
            }
            ReadBehavior::Stale => Err(BridgeError::Stale),
            ReadBehavior::Error(msg) => Err(BridgeError::Failed(msg)),
            ReadBehavior::NeverCloseFd => {
                let mut state = self.state.lock().unwrap();
                state.held_fds.push(fd);
                Ok(0)
            }
            ReadBehavior::OverCap => {
                let chunk = [b'x'; 64 * 1024];
                let target = MAX_TYPE_BYTES + 1;
                let mut written = 0;
                while written < target {
                    let to_write = (target - written).min(chunk.len());
                    match rustix::io::write(&fd, &chunk[..to_write]) {
                        Ok(n) => written += n,
                        Err(rustix::io::Errno::INTR) => continue,
                        Err(rustix::io::Errno::PIPE) => break,
                        Err(e) => return Err(BridgeError::Failed(e.to_string())),
                    }
                }
                drop(fd);
                Ok(written as u64)
            }
        }
    }
}

async fn fake_bridge(
    state: Arc<Mutex<FakeBridgeState>>,
) -> (zbus::Connection, zbus::names::UniqueName<'static>) {
    let connection = zbus::Connection::session().await.unwrap();
    connection
        .object_server()
        .at(BRIDGE_OBJECT_PATH, FakeBridge { state })
        .await
        .unwrap();
    connection
        .request_name_with_flags(
            SHELL_BUS_NAME,
            zbus::fdo::RequestNameFlags::DoNotQueue.into(),
        )
        .await
        .unwrap();
    connection
        .request_name_with_flags(
            BRIDGE_BUS_NAME,
            zbus::fdo::RequestNameFlags::DoNotQueue.into(),
        )
        .await
        .unwrap();
    let unique = connection.unique_name().unwrap().to_owned();
    (connection, unique.into())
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

fn default_settings() -> CaptureSettings {
    CaptureSettings {
        ignore_events: false,
        ignore_only_next_event: false,
        ignored_types: Vec::new(),
        enabled_types: vec![Group::Text, Group::Images],
        ignored_apps: Vec::new(),
        ignore_all_apps_except_listed: false,
        ignore_regexp: IgnoreRegexps::default(),
        show_special_symbols: false,
        image_label: "Image".into(),
    }
}

fn history_settings() -> HistorySettings {
    HistorySettings {
        history_size: 100,
        max_bytes: 1024 * 1_048_576,
        sort_by: SortBy::LastCopiedAt,
        pin_to: PinTo::Top,
    }
}

#[test]
fn boundary_violating_selection_events_are_dropped_whole_and_the_stream_survives() {
    assert_private_bus();
    let _guard = bus_lock();

    let state = Arc::new(Mutex::new(FakeBridgeState::new(ReadBehavior::Bytes(
        b"valid".to_vec(),
    ))));
    zbus::block_on(async {
        let (server_conn, trusted_name) = fake_bridge(Arc::clone(&state)).await;
        let client_conn = zbus::Connection::session().await.unwrap();
        let temp = tempfile::tempdir().unwrap();
        let (worker, outcome_rx) = start_capture_worker(
            temp.path().to_path_buf(),
            history_settings(),
            client_conn.clone(),
            trusted_name.clone(),
            None,
        )
        .unwrap();

        let stream = subscribe_selection_changed(&client_conn, &trusted_name)
            .await
            .unwrap();
        futures_lite::pin!(stream);
        let log = global_log();

        // 33 MIME names: dropped whole — truncation could cut the secret hint (§2.3).
        let many: Vec<String> = (0..33).map(|i| format!("type/{i}")).collect();
        let many_refs: Vec<&str> = many.iter().map(String::as_str).collect();
        emit_selection_changed(
            &server_conn,
            1,
            "CLIPBOARD",
            &many_refs,
            "app",
            "app",
            false,
        )
        .await;
        // A 256-byte MIME name.
        let long_name = "x".repeat(256);
        emit_selection_changed(
            &server_conn,
            2,
            "CLIPBOARD",
            &[&long_name],
            "app",
            "app",
            false,
        )
        .await;
        // A non-ASCII app id.
        emit_selection_changed(
            &server_conn,
            3,
            "CLIPBOARD",
            &["text/plain"],
            "café",
            "café",
            false,
        )
        .await;

        let none = futures_lite::future::or(
            async {
                use futures_lite::StreamExt;
                stream.next().await
            },
            async {
                async_io::Timer::after(Duration::from_millis(500)).await;
                None
            },
        )
        .await;
        assert!(none.is_none(), "boundary-violating events must not surface");
        // The drops came from the boundary check, not from a missed subscription.
        let text = String::from_utf8_lossy(&log.0.lock().unwrap()).into_owned();
        let rejected = text
            .lines()
            .filter(|line| {
                line.contains("bridge value rejected") && line.contains("SelectionChanged")
            })
            .count();
        assert!(
            rejected >= 3,
            "one rejection line per violating event, got: {text}"
        );
        assert!(!text.contains("café") && !text.contains(&long_name));

        // A valid event after them is still delivered: the stream did not end.
        emit_selection_changed(
            &server_conn,
            9,
            "CLIPBOARD",
            &["text/plain"],
            "app",
            "app",
            false,
        )
        .await;
        let event = futures_lite::future::or(
            async {
                use futures_lite::StreamExt;
                stream.next().await
            },
            async {
                async_io::Timer::after(Duration::from_secs(2)).await;
                None
            },
        )
        .await
        .expect("the valid event after the violations");
        assert_eq!(event.serial, 9);

        worker.send_blocking(event, default_settings()).unwrap();
        let (outcome, _) = outcome_rx.recv_blocking().unwrap();
        assert!(matches!(outcome, CaptureOutcome::Stored { .. }));
        worker.stop_and_join();
        drop(server_conn);

        let store = Store::open_in_shared(temp.path()).unwrap();
        assert_eq!(store.load_items(true).unwrap().len(), 1);
    });
}

#[derive(Clone, Default)]
struct Buffer(Arc<Mutex<Vec<u8>>>);

/// One global subscriber per test binary: `try_init` succeeds only once, so every test that reads
/// log lines shares this buffer instead of installing its own (capture-pipeline.md recipe).
fn global_log() -> Buffer {
    static LOG: std::sync::OnceLock<Buffer> = std::sync::OnceLock::new();
    let buffer = LOG
        .get_or_init(|| {
            let buffer = Buffer::default();
            let _ = tracing_subscriber::fmt()
                .with_writer(buffer.clone())
                .try_init();
            buffer
        })
        .clone();
    tracing::callsite::rebuild_interest_cache();
    buffer
}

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
fn text_event_stores_row() {
    assert_private_bus();
    let _guard = bus_lock();

    let state = Arc::new(Mutex::new(FakeBridgeState::new(ReadBehavior::Bytes(
        b"hello world".to_vec(),
    ))));
    zbus::block_on(async {
        let (server_conn, trusted_name) = fake_bridge(state).await;
        let client_conn = zbus::Connection::session().await.unwrap();
        let temp = tempfile::tempdir().unwrap();

        let (worker, outcome_rx) = start_capture_worker(
            temp.path().to_path_buf(),
            history_settings(),
            client_conn,
            trusted_name,
            None,
        )
        .unwrap();

        let event = SelectionEvent {
            serial: 1,
            selection: Selection::Clipboard,
            mime_types: vec!["text/plain".into()],
            app_id: "org.gnome.TextEditor".into(),
            wm_class: "org.gnome.TextEditor".into(),
            from_coppy: false,
        };

        worker.send_blocking(event, default_settings()).unwrap();
        let (outcome, _) = outcome_rx.recv_blocking().unwrap();
        assert!(matches!(outcome, CaptureOutcome::Stored { .. }));

        worker.stop_and_join();
        drop(server_conn);

        let store = Store::open_in_shared(temp.path()).unwrap();
        let items = store.load_items(true).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].title, "hello world");
        assert_eq!(
            items[0].contents[0].value.as_deref(),
            Some(b"hello world".as_slice())
        );
    });
}

#[test]
fn two_type_event_reads_in_order_and_stores_both() {
    assert_private_bus();
    let _guard = bus_lock();

    let state = Arc::new(Mutex::new(FakeBridgeState::new(ReadBehavior::Bytes(
        b"fallback".to_vec(),
    ))));
    {
        let mut s = state.lock().unwrap();
        s.behavior_map.insert(
            (1, "UTF8_STRING".into()),
            ReadBehavior::Bytes(b"plain text".to_vec()),
        );
        s.behavior_map.insert(
            (1, "text/html".into()),
            ReadBehavior::Bytes(b"<p>html text</p>".to_vec()),
        );
    }

    zbus::block_on(async {
        let (server_conn, trusted_name) = fake_bridge(Arc::clone(&state)).await;
        let client_conn = zbus::Connection::session().await.unwrap();
        let temp = tempfile::tempdir().unwrap();

        let (worker, outcome_rx) = start_capture_worker(
            temp.path().to_path_buf(),
            history_settings(),
            client_conn,
            trusted_name,
            None,
        )
        .unwrap();

        let event = SelectionEvent {
            serial: 1,
            selection: Selection::Clipboard,
            mime_types: vec!["UTF8_STRING".into(), "text/html".into()],
            app_id: "org.mozilla.firefox".into(),
            wm_class: "firefox".into(),
            from_coppy: false,
        };

        worker.send_blocking(event, default_settings()).unwrap();
        let (outcome, _) = outcome_rx.recv_blocking().unwrap();
        assert!(matches!(outcome, CaptureOutcome::Stored { .. }));

        worker.stop_and_join();
        drop(server_conn);

        let calls = state.lock().unwrap().calls.clone();
        assert_eq!(
            calls,
            vec![(1, "UTF8_STRING".into()), (1, "text/html".into())]
        );

        let store = Store::open_in_shared(temp.path()).unwrap();
        let items = store.load_items(true).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].contents.len(), 2);
        let mimes: Vec<&str> = items[0]
            .contents
            .iter()
            .map(|c| c.mime_type.as_str())
            .collect();
        assert!(mimes.contains(&"text/plain;charset=utf-8"));
        assert!(mimes.contains(&"text/html"));
    });
}

#[test]
fn stale_on_first_read_aborts_silently_and_continues_with_next() {
    assert_private_bus();
    let _guard = bus_lock();

    let state = Arc::new(Mutex::new(FakeBridgeState::new(ReadBehavior::Bytes(
        b"next content".to_vec(),
    ))));
    {
        let mut s = state.lock().unwrap();
        s.behavior_map
            .insert((1, "text/plain".into()), ReadBehavior::Stale);
    }

    zbus::block_on(async {
        let (server_conn, trusted_name) = fake_bridge(Arc::clone(&state)).await;
        let client_conn = zbus::Connection::session().await.unwrap();
        let temp = tempfile::tempdir().unwrap();

        let (worker, outcome_rx) = start_capture_worker(
            temp.path().to_path_buf(),
            history_settings(),
            client_conn,
            trusted_name,
            None,
        )
        .unwrap();

        let event1 = SelectionEvent {
            serial: 1,
            selection: Selection::Clipboard,
            mime_types: vec!["text/plain".into()],
            app_id: "app1".into(),
            wm_class: "app1".into(),
            from_coppy: false,
        };
        worker.send_blocking(event1, default_settings()).unwrap();
        let (outcome1, _) = outcome_rx.recv_blocking().unwrap();
        assert!(matches!(outcome1, CaptureOutcome::Aborted(Stale)));

        let event2 = SelectionEvent {
            serial: 2,
            selection: Selection::Clipboard,
            mime_types: vec!["text/plain".into()],
            app_id: "app2".into(),
            wm_class: "app2".into(),
            from_coppy: false,
        };
        worker.send_blocking(event2, default_settings()).unwrap();
        let (outcome2, _) = outcome_rx.recv_blocking().unwrap();
        assert!(matches!(outcome2, CaptureOutcome::Stored { .. }));

        worker.stop_and_join();
        drop(server_conn);

        let store = Store::open_in_shared(temp.path()).unwrap();
        let items = store.load_items(true).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(
            items[0].contents[0].value.as_deref(),
            Some(b"next content".as_slice())
        );
    });
}

#[test]
fn non_stale_dbus_error_on_html_stores_without_html() {
    assert_private_bus();
    let _guard = bus_lock();

    let state = Arc::new(Mutex::new(FakeBridgeState::new(ReadBehavior::Bytes(
        b"plain".to_vec(),
    ))));
    {
        let mut s = state.lock().unwrap();
        s.behavior_map.insert(
            (1, "UTF8_STRING".into()),
            ReadBehavior::Bytes(b"plain text".to_vec()),
        );
        s.behavior_map.insert(
            (1, "text/html".into()),
            ReadBehavior::Error("io.github.smlblr.Coppy.Error.Unknown".into()),
        );
    }

    zbus::block_on(async {
        let (server_conn, trusted_name) = fake_bridge(Arc::clone(&state)).await;
        let client_conn = zbus::Connection::session().await.unwrap();
        let temp = tempfile::tempdir().unwrap();

        let (worker, outcome_rx) = start_capture_worker(
            temp.path().to_path_buf(),
            history_settings(),
            client_conn,
            trusted_name,
            None,
        )
        .unwrap();

        let event = SelectionEvent {
            serial: 1,
            selection: Selection::Clipboard,
            mime_types: vec!["UTF8_STRING".into(), "text/html".into()],
            app_id: "browser".into(),
            wm_class: "browser".into(),
            from_coppy: false,
        };
        worker.send_blocking(event, default_settings()).unwrap();
        let (outcome, _) = outcome_rx.recv_blocking().unwrap();
        assert!(matches!(outcome, CaptureOutcome::Stored { .. }));

        worker.stop_and_join();
        drop(server_conn);

        let store = Store::open_in_shared(temp.path()).unwrap();
        let items = store.load_items(true).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].contents.len(), 1);
        assert_eq!(items[0].contents[0].mime_type, "text/plain;charset=utf-8");
    });
}

#[test]
fn read_over_max_type_bytes_skipped_and_capacity_bounded() {
    assert_private_bus();
    let _guard = bus_lock();

    let (read_end, write_end) = rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC).unwrap();
    let writer_handle = thread::spawn(move || {
        let chunk = [b'a'; 64 * 1024];
        let target = MAX_TYPE_BYTES + 1;
        let mut written = 0;
        while written < target {
            let to_write = (target - written).min(chunk.len());
            match rustix::io::write(&write_end, &chunk[..to_write]) {
                Ok(n) => written += n,
                Err(rustix::io::Errno::INTR) => continue,
                Err(rustix::io::Errno::PIPE) => break,
                Err(e) => panic!("write failed: {e}"),
            }
        }
    });

    let outcome = drain_pipe(
        read_end,
        MAX_TYPE_BYTES,
        READ_STALL,
        Instant::now() + Duration::from_secs(30),
        None,
    )
    .unwrap();
    writer_handle.join().unwrap();
    match outcome {
        DrainOutcome::OverCap(bytes) => {
            assert!(bytes.capacity() <= MAX_TYPE_BYTES + 1);
        }
        DrainOutcome::Success(_) => panic!("expected OverCap, got Success"),
    }

    let buffer = global_log();

    let state = Arc::new(Mutex::new(FakeBridgeState::new(ReadBehavior::Bytes(
        b"text".to_vec(),
    ))));
    {
        let mut s = state.lock().unwrap();
        s.behavior_map.insert(
            (1, "UTF8_STRING".into()),
            ReadBehavior::Bytes(b"good text".to_vec()),
        );
        s.behavior_map
            .insert((1, "text/html".into()), ReadBehavior::OverCap);
    }

    zbus::block_on(async {
        let (server_conn, trusted_name) = fake_bridge(Arc::clone(&state)).await;
        let client_conn = zbus::Connection::session().await.unwrap();
        let temp = tempfile::tempdir().unwrap();

        let (worker, outcome_rx) = start_capture_worker(
            temp.path().to_path_buf(),
            history_settings(),
            client_conn,
            trusted_name,
            None,
        )
        .unwrap();

        let event = SelectionEvent {
            serial: 1,
            selection: Selection::Clipboard,
            mime_types: vec!["UTF8_STRING".into(), "text/html".into()],
            app_id: "test".into(),
            wm_class: "test".into(),
            from_coppy: false,
        };

        worker.send_blocking(event, default_settings()).unwrap();
        let (outcome, _) = outcome_rx.recv_blocking().unwrap();
        assert!(matches!(outcome, CaptureOutcome::Stored { .. }));

        worker.stop_and_join();
        drop(server_conn);

        let store = Store::open_in_shared(temp.path()).unwrap();
        let items = store.load_items(true).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].contents.len(), 1);
        assert_eq!(items[0].contents[0].mime_type, "text/plain;charset=utf-8");

        let log = String::from_utf8_lossy(&buffer.0.lock().unwrap()).to_string();
        assert!(log.contains("over cap"));
    });
}

#[test]
fn fake_that_never_closes_fd_times_out() {
    assert_private_bus();
    let _guard = bus_lock();

    let state = Arc::new(Mutex::new(FakeBridgeState::new(ReadBehavior::NeverCloseFd)));
    zbus::block_on(async {
        let (server_conn, trusted_name) = fake_bridge(Arc::clone(&state)).await;
        let client_conn = zbus::Connection::session().await.unwrap();
        let temp = tempfile::tempdir().unwrap();

        let (worker, outcome_rx) = start_capture_worker(
            temp.path().to_path_buf(),
            history_settings(),
            client_conn,
            trusted_name,
            None,
        )
        .unwrap();

        let start = std::time::Instant::now();
        let event1 = SelectionEvent {
            serial: 1,
            selection: Selection::Clipboard,
            mime_types: vec!["text/plain".into()],
            app_id: "test".into(),
            wm_class: "test".into(),
            from_coppy: false,
        };
        worker.send_blocking(event1, default_settings()).unwrap();
        let (outcome1, _) = outcome_rx.recv_blocking().unwrap();
        let elapsed = start.elapsed();
        assert!(elapsed >= READ_STALL);
        assert!(elapsed <= READ_STALL + Duration::from_secs(1));
        assert!(matches!(
            outcome1,
            CaptureOutcome::Skipped(SkipReason::NoContent)
        ));

        {
            let mut s = state.lock().unwrap();
            s.default_behavior = ReadBehavior::Bytes(b"success".to_vec());
        }
        let event2 = SelectionEvent {
            serial: 2,
            selection: Selection::Clipboard,
            mime_types: vec!["text/plain".into()],
            app_id: "test".into(),
            wm_class: "test".into(),
            from_coppy: false,
        };
        worker.send_blocking(event2, default_settings()).unwrap();
        let (outcome2, _) = outcome_rx.recv_blocking().unwrap();
        assert!(matches!(outcome2, CaptureOutcome::Stored { .. }));

        worker.stop_and_join();
        drop(server_conn);
    });
}

#[test]
fn signal_from_untrusted_unique_name_is_ignored() {
    assert_private_bus();
    let _guard = bus_lock();

    zbus::block_on(async {
        let (server_conn, trusted_name) = fake_bridge(Arc::new(Mutex::new(FakeBridgeState::new(
            ReadBehavior::Bytes(b"".to_vec()),
        ))))
        .await;
        let client_conn = zbus::Connection::session().await.unwrap();
        let untrusted_conn = zbus::Connection::session().await.unwrap();

        let stream = subscribe_selection_changed(&client_conn, &trusted_name)
            .await
            .unwrap();
        futures_lite::pin!(stream);

        emit_selection_changed(
            &untrusted_conn,
            1,
            "CLIPBOARD",
            &["text/plain"],
            "attacker",
            "attacker",
            false,
        )
        .await;

        emit_selection_changed(
            &server_conn,
            2,
            "CLIPBOARD",
            &["text/plain"],
            "trusted",
            "trusted",
            false,
        )
        .await;

        let next_event = futures_lite::future::or(
            async {
                use futures_lite::StreamExt;
                stream.next().await
            },
            async {
                async_io::Timer::after(Duration::from_millis(500)).await;
                None
            },
        )
        .await;

        let event = next_event.expect("expected event from trusted connection");
        assert_eq!(event.serial, 2);
        assert_eq!(event.app_id, "trusted");

        drop(server_conn);
    });
}

#[test]
fn lower_serial_after_higher_serial_is_processed() {
    assert_private_bus();
    let _guard = bus_lock();

    let state = Arc::new(Mutex::new(FakeBridgeState::new(ReadBehavior::Bytes(
        b"default".to_vec(),
    ))));
    {
        let mut s = state.lock().unwrap();
        s.behavior_map.insert(
            (100, "text/plain".into()),
            ReadBehavior::Bytes(b"data100".to_vec()),
        );
        s.behavior_map.insert(
            (1, "text/plain".into()),
            ReadBehavior::Bytes(b"data1".to_vec()),
        );
    }
    zbus::block_on(async {
        let (server_conn, trusted_name) = fake_bridge(state).await;
        let client_conn = zbus::Connection::session().await.unwrap();
        let temp = tempfile::tempdir().unwrap();

        let (worker, outcome_rx) = start_capture_worker(
            temp.path().to_path_buf(),
            history_settings(),
            client_conn,
            trusted_name,
            None,
        )
        .unwrap();

        let event1 = SelectionEvent {
            serial: 100,
            selection: Selection::Clipboard,
            mime_types: vec!["text/plain".into()],
            app_id: "app".into(),
            wm_class: "app".into(),
            from_coppy: false,
        };
        worker.send_blocking(event1, default_settings()).unwrap();
        let (outcome1, _) = outcome_rx.recv_blocking().unwrap();
        assert!(matches!(outcome1, CaptureOutcome::Stored { .. }));

        let event2 = SelectionEvent {
            serial: 1,
            selection: Selection::Clipboard,
            mime_types: vec!["text/plain".into()],
            app_id: "app".into(),
            wm_class: "app".into(),
            from_coppy: false,
        };
        worker.send_blocking(event2, default_settings()).unwrap();
        let (outcome2, _) = outcome_rx.recv_blocking().unwrap();
        assert!(matches!(outcome2, CaptureOutcome::Stored { .. }));

        worker.stop_and_join();
        drop(server_conn);

        let store = Store::open_in_shared(temp.path()).unwrap();
        let items = store.load_items(false).unwrap();
        assert_eq!(items.len(), 2);
    });
}

#[test]
fn newer_event_queued_during_read_aborts_older() {
    assert_private_bus();
    let _guard = bus_lock();

    let state = Arc::new(Mutex::new(FakeBridgeState::new(ReadBehavior::Bytes(
        b"newer text".to_vec(),
    ))));

    zbus::block_on(async {
        let (server_conn, trusted_name) = fake_bridge(state).await;
        let client_conn = zbus::Connection::session().await.unwrap();
        let temp = tempfile::tempdir().unwrap();

        let (worker, outcome_rx) = start_capture_worker(
            temp.path().to_path_buf(),
            history_settings(),
            client_conn,
            trusted_name,
            None,
        )
        .unwrap();

        let event1 = SelectionEvent {
            serial: 1,
            selection: Selection::Clipboard,
            mime_types: vec!["text/plain".into(), "text/html".into()],
            app_id: "app".into(),
            wm_class: "app".into(),
            from_coppy: false,
        };
        let event2 = SelectionEvent {
            serial: 2,
            selection: Selection::Clipboard,
            mime_types: vec!["text/plain".into()],
            app_id: "app".into(),
            wm_class: "app".into(),
            from_coppy: false,
        };

        worker.send_blocking(event1, default_settings()).unwrap();
        worker.send_blocking(event2, default_settings()).unwrap();

        let (first_outcome, _) = outcome_rx.recv_blocking().unwrap();
        let (second_outcome, _) = outcome_rx.recv_blocking().unwrap();

        assert!(matches!(first_outcome, CaptureOutcome::Aborted(Stale)));
        assert!(matches!(second_outcome, CaptureOutcome::Stored { .. }));

        worker.stop_and_join();
        drop(server_conn);
    });
}

fn text_event(serial: u64) -> SelectionEvent {
    SelectionEvent {
        serial,
        selection: Selection::Clipboard,
        mime_types: vec!["text/plain".into()],
        app_id: "app".into(),
        wm_class: "app".into(),
        from_coppy: false,
    }
}

#[test]
fn newer_event_aborts_a_single_read_already_in_flight() {
    assert_private_bus();
    let _guard = bus_lock();

    let state = Arc::new(Mutex::new(FakeBridgeState::new(ReadBehavior::NeverCloseFd)));
    state.lock().unwrap().behavior_map.insert(
        (2, "text/plain".into()),
        ReadBehavior::Bytes(b"newer".to_vec()),
    );
    zbus::block_on(async {
        let (server_conn, trusted_name) = fake_bridge(Arc::clone(&state)).await;
        let client_conn = zbus::Connection::session().await.unwrap();
        let temp = tempfile::tempdir().unwrap();
        let (worker, outcome_rx) = start_capture_worker(
            temp.path().to_path_buf(),
            history_settings(),
            client_conn,
            trusted_name,
            None,
        )
        .unwrap();

        worker
            .send_blocking(text_event(1), default_settings())
            .unwrap();
        // Wait until serial 1's read is in flight before queueing serial 2.
        for _ in 0..200 {
            if !state.lock().unwrap().calls.is_empty() {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(state.lock().unwrap().calls.len(), 1);
        let start = Instant::now();
        worker
            .send_blocking(text_event(2), default_settings())
            .unwrap();

        let (first, _) = outcome_rx.recv_blocking().unwrap();
        assert!(matches!(first, CaptureOutcome::Aborted(Stale)));
        assert!(
            start.elapsed() < READ_STALL / 2,
            "the abort waited for the stall timeout"
        );
        let (second, _) = outcome_rx.recv_blocking().unwrap();
        assert!(matches!(second, CaptureOutcome::Stored { .. }));

        worker.stop_and_join();
        drop(server_conn);
    });
}

#[test]
fn stop_returns_at_once_while_a_read_hangs() {
    assert_private_bus();
    let _guard = bus_lock();

    let state = Arc::new(Mutex::new(FakeBridgeState::new(ReadBehavior::NeverCloseFd)));
    zbus::block_on(async {
        let (server_conn, trusted_name) = fake_bridge(Arc::clone(&state)).await;
        let client_conn = zbus::Connection::session().await.unwrap();
        let temp = tempfile::tempdir().unwrap();
        let (worker, _outcome_rx) = start_capture_worker(
            temp.path().to_path_buf(),
            history_settings(),
            client_conn,
            trusted_name,
            None,
        )
        .unwrap();

        worker
            .send_blocking(text_event(1), default_settings())
            .unwrap();
        for _ in 0..200 {
            if !state.lock().unwrap().calls.is_empty() {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        let start = Instant::now();
        let stopped = worker.stop();
        assert!(
            start.elapsed() < Duration::from_millis(50),
            "stop blocked the caller"
        );
        stopped.join();
        assert!(
            start.elapsed() < READ_STALL / 2,
            "the hung read was not aborted"
        );
        drop(server_conn);
    });
}

#[test]
fn a_trickling_source_is_cut_at_the_deadline() {
    let (read_end, write_end) = rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC).unwrap();
    let writer = thread::spawn(move || {
        for _ in 0..40 {
            if rustix::io::write(&write_end, b"x").is_err() {
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
    });
    let start = Instant::now();
    let outcome = drain_pipe(
        read_end,
        MAX_TYPE_BYTES,
        Duration::from_millis(200),
        start + Duration::from_millis(500),
        None,
    );
    let elapsed = start.elapsed();
    assert_eq!(outcome, Err(DrainError::Timeout));
    assert!(elapsed >= Duration::from_millis(500) && elapsed < Duration::from_millis(800));
    writer.join().unwrap();
}

#[test]
fn history_settings_sent_with_an_event_trim_at_that_add() {
    assert_private_bus();
    let _guard = bus_lock();

    let state = Arc::new(Mutex::new(FakeBridgeState::new(ReadBehavior::Bytes(
        b"x".to_vec(),
    ))));
    for serial in 1..=4u64 {
        state.lock().unwrap().behavior_map.insert(
            (serial, "text/plain".into()),
            ReadBehavior::Bytes(format!("copy {serial}").into_bytes()),
        );
    }
    zbus::block_on(async {
        let (server_conn, trusted_name) = fake_bridge(Arc::clone(&state)).await;
        let client_conn = zbus::Connection::session().await.unwrap();
        let temp = tempfile::tempdir().unwrap();
        let (worker, outcome_rx) = start_capture_worker(
            temp.path().to_path_buf(),
            history_settings(),
            client_conn,
            trusted_name,
            None,
        )
        .unwrap();

        for serial in 1..=3 {
            worker
                .send_blocking(text_event(serial), default_settings())
                .unwrap();
            let (outcome, _) = outcome_rx.recv_blocking().unwrap();
            assert!(matches!(outcome, CaptureOutcome::Stored { .. }));
        }
        let mut lowered = history_settings();
        lowered.history_size = 1;
        worker.event_sender().set_history_settings(lowered);
        worker
            .send_blocking(text_event(4), default_settings())
            .unwrap();
        let (outcome, _) = outcome_rx.recv_blocking().unwrap();
        assert!(matches!(outcome, CaptureOutcome::Stored { .. }));

        worker.stop_and_join();
        drop(server_conn);
        let store = Store::open_in_shared(temp.path()).unwrap();
        assert_eq!(store.load_items(false).unwrap().len(), 1);
    });
}

#[test]
fn a_store_that_cannot_open_pauses_capture_instead_of_dying() {
    assert_private_bus();
    let _guard = bus_lock();

    let temp = tempfile::tempdir().unwrap();
    {
        let store = Store::open_in(temp.path()).unwrap();
        store
            .connection()
            .execute_batch("PRAGMA user_version = 999")
            .unwrap();
    }
    let state = Arc::new(Mutex::new(FakeBridgeState::new(ReadBehavior::Bytes(
        b"x".to_vec(),
    ))));
    zbus::block_on(async {
        let (server_conn, trusted_name) = fake_bridge(Arc::clone(&state)).await;
        let client_conn = zbus::Connection::session().await.unwrap();
        let (worker, outcome_rx) = start_capture_worker(
            temp.path().to_path_buf(),
            history_settings(),
            client_conn,
            trusted_name,
            None,
        )
        .unwrap();

        let (at_start, _) = outcome_rx.recv_blocking().unwrap();
        assert!(matches!(at_start, CaptureOutcome::Paused(_)));
        worker
            .send_blocking(text_event(1), default_settings())
            .unwrap();
        let (on_copy, _) = outcome_rx.recv_blocking().unwrap();
        assert!(matches!(on_copy, CaptureOutcome::Paused(_)));
        assert!(
            state.lock().unwrap().calls.is_empty(),
            "read without a store"
        );

        worker.stop_and_join();
        drop(server_conn);
    });
}

/// A little-endian D-Bus message as a hostile peer may send it: the header flag `0x80` and the
/// header field `200`, which no specification defines and a receiver must ignore.
fn with_unknown_flag_and_field(message: &zbus::Message) -> Vec<u8> {
    let data = message.data();
    let word = |at: usize| u32::from_le_bytes(data[at..at + 4].try_into().unwrap()) as usize;
    assert_eq!(
        data[0], b'l',
        "the builder writes this machine's byte order"
    );
    let fields_end = 16 + word(12);
    let body = &data[fields_end.next_multiple_of(8)..];
    let mut out = data[..fields_end].to_vec();
    out[2] |= 0x80;
    out.resize(out.len().next_multiple_of(8), 0);
    // (yv): the code, then a variant of signature "s" holding "x".
    out.extend([200, 1, b's', 0, 1, 0, 0, 0, b'x', 0]);
    let length = u32::try_from(out.len() - 16).unwrap();
    out[12..16].copy_from_slice(&length.to_le_bytes());
    out.resize(out.len().next_multiple_of(8), 0);
    out.extend(body);
    out
}

/// A peer that speaks the wire protocol itself, so no library refuses what it sends.
fn raw_peer() -> std::os::unix::net::UnixStream {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::fs::MetadataExt;
    let address = std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap();
    let path = address
        .strip_prefix("unix:path=")
        .and_then(|rest| rest.split(',').next())
        .expect("dbus-run-session gives a unix:path address");
    let mut socket = std::os::unix::net::UnixStream::connect(path).unwrap();
    let uid = std::fs::metadata("/proc/self").unwrap().uid().to_string();
    let hex: String = uid.bytes().map(|byte| format!("{byte:02x}")).collect();
    write!(socket, "\0AUTH EXTERNAL {hex}\r\n").unwrap();
    let mut reply = String::new();
    BufReader::new(socket.try_clone().unwrap())
        .read_line(&mut reply)
        .unwrap();
    assert!(
        reply.starts_with("OK "),
        "the bus refused the peer: {reply}"
    );
    socket.write_all(b"BEGIN\r\n").unwrap();
    let hello = zbus::Message::method_call("/org/freedesktop/DBus", "Hello")
        .unwrap()
        .destination("org.freedesktop.DBus")
        .unwrap()
        .interface("org.freedesktop.DBus")
        .unwrap()
        .build(&())
        .unwrap();
    socket.write_all(hello.data()).unwrap();
    socket
}

/// RUSTSEC-2026-0724, RUSTSEC-2026-0740: one message from any peer on the bus must not end the
/// stream capture reads from, which stopped recording with nothing shown to the user.
#[test]
fn a_message_with_unknown_header_parts_does_not_end_capture() {
    use futures_lite::StreamExt;
    use std::io::Write;
    assert_private_bus();
    let _guard = bus_lock();
    zbus::block_on(async {
        let app = zbus::Connection::session().await.unwrap();
        let bridge = zbus::Connection::session().await.unwrap();
        let bridge_name = bridge.unique_name().unwrap().clone();
        let stream = subscribe_selection_changed(&app, &bridge_name)
            .await
            .unwrap();
        futures_lite::pin!(stream);

        let hostile = zbus::Message::signal("/x", "org.example.Hostile", "Ping")
            .unwrap()
            .destination(app.unique_name().unwrap())
            .unwrap()
            .build(&("hello",))
            .unwrap();
        let mut peer = raw_peer();
        peer.write_all(&with_unknown_flag_and_field(&hostile))
            .unwrap();
        // The bus handles the peer's own messages in order; give it time to pass this one on.
        thread::sleep(Duration::from_millis(300));

        bridge
            .emit_signal(
                None::<&str>,
                BRIDGE_OBJECT_PATH,
                "io.github.smlblr.Coppy.GnomeBridge1",
                "SelectionChanged",
                &(7u64, "clipboard", vec!["text/plain"], "app", "app", false),
            )
            .await
            .unwrap();
        let event = futures_lite::future::or(async { stream.next().await }, async {
            async_io::Timer::after(Duration::from_secs(5)).await;
            None
        })
        .await;
        assert_eq!(
            event.map(|event| event.serial),
            Some(7),
            "the copy made after the hostile message still arrives"
        );
    });
}
