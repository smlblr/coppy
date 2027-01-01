//! Integration tests for the single store writer and reader model (TASK-2.3.1).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use coppy_core::capture::{CaptureOutcome, ReadError, SelectionReader};
use coppy_core::clock::SystemClock;
use coppy_core::content::{Content, Group, NewItem};
use coppy_core::order::{PinTo, SortBy, pin_alphabet};
use coppy_core::rules::{CaptureSettings, IgnoreRegexps, Selection, SelectionEvent};
use coppy_core::store::blobs::{blob_path, write_blob};
use coppy_core::store::{
    Checkpoint, ClearOutcome, Edit, EditOutcome, History, HistorySettings, PinOutcome, Reason,
    Store,
};
use coppy_desktop::store_worker::{
    StoreCommand, StoreWorkerHandle, StoreWorkerReceivers, execute_command, start_store_worker,
};
use tempfile::TempDir;

type ResponseMap = Arc<Mutex<HashMap<(u64, String), Vec<u8>>>>;
type DelayMap = Arc<Mutex<HashMap<(u64, String), Duration>>>;

struct MockReader {
    responses: ResponseMap,
    delays: DelayMap,
    queue_check: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
}

impl MockReader {
    fn new() -> Self {
        Self {
            responses: Arc::new(Mutex::new(HashMap::new())),
            delays: Arc::new(Mutex::new(HashMap::new())),
            queue_check: None,
        }
    }

    fn add_response(&self, serial: u64, mime: &str, bytes: Vec<u8>) {
        self.responses
            .lock()
            .unwrap()
            .insert((serial, mime.to_string()), bytes);
    }

    fn add_delay(&self, serial: u64, mime: &str, delay: Duration) {
        self.delays
            .lock()
            .unwrap()
            .insert((serial, mime.to_string()), delay);
    }

    fn set_queue_check(&mut self, check: Arc<dyn Fn() -> bool + Send + Sync>) {
        self.queue_check = Some(check);
    }
}

impl SelectionReader for MockReader {
    fn read(&mut self, serial: u64, mime: &str) -> Result<Vec<u8>, ReadError> {
        if let Some(delay) = self.delays.lock().unwrap().get(&(serial, mime.to_string())) {
            let start = Instant::now();
            while start.elapsed() < *delay {
                if let Some(check) = &self.queue_check {
                    if check() {
                        return Err(ReadError::Stale);
                    }
                }
                thread::sleep(Duration::from_millis(10));
            }
        }
        if let Some(check) = &self.queue_check {
            if check() {
                return Err(ReadError::Stale);
            }
        }
        self.responses
            .lock()
            .unwrap()
            .get(&(serial, mime.to_string()))
            .cloned()
            .ok_or(ReadError::Stale)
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

fn create_worker(
    dir: &Path,
    settings: HistorySettings,
) -> (StoreWorkerHandle, StoreWorkerReceivers) {
    start_store_worker(dir.to_path_buf(), settings).expect("start store worker")
}

fn make_text_event(serial: u64, text: &str, reader: &MockReader) -> SelectionEvent {
    reader.add_response(serial, "text/plain;charset=utf-8", text.as_bytes().to_vec());
    SelectionEvent {
        serial,
        selection: Selection::Clipboard,
        mime_types: vec!["text/plain;charset=utf-8".to_string()],
        app_id: "org.gnome.TextEditor".to_string(),
        wm_class: "org.gnome.TextEditor".to_string(),
        from_coppy: false,
    }
}

fn make_image_event(serial: u64, png_bytes: Vec<u8>, reader: &MockReader) -> SelectionEvent {
    reader.add_response(serial, "image/png", png_bytes);
    SelectionEvent {
        serial,
        selection: Selection::Clipboard,
        mime_types: vec!["image/png".to_string()],
        app_id: "org.gnome.TextEditor".to_string(),
        wm_class: "org.gnome.TextEditor".to_string(),
        from_coppy: false,
    }
}

fn add_fixture_item(dir: &Path, text: &str) -> i64 {
    let mut history = History::open(dir, SystemClock, history_settings()).expect("open history");
    let outcome = history
        .add(NewItem {
            contents: vec![Content {
                mime_type: "text/plain;charset=utf-8".to_string(),
                bytes: text.as_bytes().to_vec(),
            }],
            first_copied_at: 100,
            last_copied_at: 100,
            number_of_copies: 1,
            title: text.to_string(),
            title_is_alias: false,
            application: None,
            pin: None,
        })
        .expect("add fixture item");
    outcome.id
}

/// Criterion 3(a):
/// A capture whose read takes 300 ms and a Pin of another item sent during that read both land:
/// the capture Stored (not Aborted), the pin applied, and no outcome or command result is an error.
#[test]
fn test_3a_slow_capture_and_pin_concurrency() {
    let temp_dir = TempDir::new().expect("temp dir");
    let existing_id = add_fixture_item(temp_dir.path(), "existing-item");

    let mut mock_reader = MockReader::new();
    mock_reader.add_delay(1, "text/plain;charset=utf-8", Duration::from_millis(300));
    let event = make_text_event(1, "slow-read-text", &mock_reader);

    let (worker, rx) = create_worker(temp_dir.path(), history_settings());
    worker.attach_reader_with_queue_check(move |check| {
        mock_reader.set_queue_check(check);
        mock_reader
    });

    // Send capture
    worker
        .send_blocking(event, default_settings())
        .expect("send capture");

    // Give worker time to start reading
    thread::sleep(Duration::from_millis(50));

    // Send pin during the read
    let pin_res = worker.pin_blocking(existing_id).expect("pin existing item");
    assert!(matches!(pin_res, PinOutcome::Pinned(_)));

    // Await capture outcome
    let (outcome, _) = rx.capture_rx.recv_blocking().expect("capture outcome");
    assert!(matches!(outcome, CaptureOutcome::Stored { .. }));

    // Verify both items in store
    let reader = worker.reader();
    let existing = reader
        .load_item_blocking(existing_id, false)
        .expect("load existing")
        .expect("existing item found");
    assert!(existing.pin.is_some());

    worker.stop_and_join();
}

/// Criterion 3(b):
/// Arrival order: with item X stored, [capture of X's text, Delete(X's old id)] leaves one item
/// with number_of_copies = 2 and the delete answering false, while
/// [Delete(X's id), capture of X's text] leaves one item with number_of_copies = 1.
#[test]
fn test_3b_arrival_order() {
    // Case 1: [capture of X's text, Delete(X's old id)]
    {
        let temp_dir = TempDir::new().expect("temp dir");
        let x_id = add_fixture_item(temp_dir.path(), "repeat-text");

        let mock_reader = MockReader::new();
        let event = make_text_event(1, "repeat-text", &mock_reader);

        let (worker, rx) = create_worker(temp_dir.path(), history_settings());
        worker.attach_reader(Box::new(mock_reader));

        // Send capture then delete
        worker
            .send_blocking(event, default_settings())
            .expect("send capture");
        let deleted = worker.delete_blocking(x_id).expect("delete old id");
        assert!(!deleted, "delete of superseded id must return false");

        let (outcome, _) = rx.capture_rx.recv_blocking().expect("capture outcome");
        assert!(matches!(outcome, CaptureOutcome::Stored { .. }));

        worker.stop_and_join();

        let history =
            History::open(temp_dir.path(), SystemClock, history_settings()).expect("history");
        let summaries = history.summaries().expect("summaries");
        assert_eq!(summaries.len(), 1);
        assert_eq!(summaries[0].number_of_copies, 2);
    }

    // Case 2: [Delete(X's id), capture of X's text]
    {
        let temp_dir = TempDir::new().expect("temp dir");
        let x_id = add_fixture_item(temp_dir.path(), "repeat-text");

        let mock_reader = MockReader::new();
        let event = make_text_event(2, "repeat-text", &mock_reader);

        let (worker, rx) = create_worker(temp_dir.path(), history_settings());
        worker.attach_reader(Box::new(mock_reader));

        let deleted = worker.delete_blocking(x_id).expect("delete old id");
        assert!(deleted, "delete before capture must return true");

        worker
            .send_blocking(event, default_settings())
            .expect("send capture");
        let (outcome, _) = rx.capture_rx.recv_blocking().expect("capture outcome");
        assert!(matches!(outcome, CaptureOutcome::Stored { .. }));

        worker.stop_and_join();

        let history =
            History::open(temp_dir.path(), SystemClock, history_settings()).expect("history");
        let summaries = history.summaries().expect("summaries");
        assert_eq!(summaries.len(), 1);
        assert_eq!(summaries[0].number_of_copies, 1);
    }
}

/// Criterion 3(c):
/// A newer capture event sent during a read still aborts that read (Aborted).
#[test]
fn test_3c_newer_capture_aborts_inflight_read() {
    let temp_dir = TempDir::new().expect("temp dir");

    let mut mock_reader = MockReader::new();
    mock_reader.add_delay(1, "text/plain;charset=utf-8", Duration::from_millis(300));

    let event1 = make_text_event(1, "first-text", &mock_reader);
    let event2 = make_text_event(2, "second-text", &mock_reader);

    let (worker, rx) = create_worker(temp_dir.path(), history_settings());
    worker.attach_reader_with_queue_check(move |check| {
        mock_reader.set_queue_check(check);
        mock_reader
    });

    worker
        .send_blocking(event1, default_settings())
        .expect("send first capture");
    thread::sleep(Duration::from_millis(50));

    // Send second capture event while first is being read
    worker
        .send_blocking(event2, default_settings())
        .expect("send second capture");

    let (outcome1, _) = rx.capture_rx.recv_blocking().expect("first outcome");
    assert!(
        matches!(outcome1, CaptureOutcome::Aborted(_)),
        "first capture must be aborted"
    );

    let (outcome2, _) = rx.capture_rx.recv_blocking().expect("second outcome");
    assert!(
        matches!(outcome2, CaptureOutcome::Stored { .. }),
        "second capture must succeed"
    );

    worker.stop_and_join();
}

/// Criterion 3(d):
/// Snapshots:
/// - First snapshot equals History::summaries() of fixture store
/// - After Pin the next snapshot shows letter and row in pins section (pin_to top)
/// - After a capture the new row is first among unpinned rows
/// - After sending HistorySettings with pin_to = Bottom, pins are last
/// - Pin answering NotFound publishes nothing
/// - generation strictly increases
#[test]
fn test_3d_snapshots() {
    let temp_dir = TempDir::new().expect("temp dir");
    let id1 = add_fixture_item(temp_dir.path(), "item-1");
    let _id2 = add_fixture_item(temp_dir.path(), "item-2");

    let mut init_settings = history_settings();
    init_settings.pin_to = PinTo::Top;

    let (worker, rx) = create_worker(temp_dir.path(), init_settings.clone());

    // Initial snapshot: rows must equal History::summaries() of the fixture (TASK-2.3.1-R1 criterion 4)
    let snap1 = rx.snapshot_rx.recv_blocking().expect("initial snapshot");
    assert_eq!(snap1.generation, 1);
    let fixture_history =
        History::open(temp_dir.path(), SystemClock, init_settings).expect("open history");
    assert_eq!(snap1.rows, fixture_history.summaries().expect("summaries"));

    // Pin id1
    let pin_res = worker.pin_blocking(id1).expect("pin id1");
    let letter = match pin_res {
        PinOutcome::Pinned(l) => l,
        _ => panic!("expected pinned"),
    };
    let snap2 = rx.snapshot_rx.recv_blocking().expect("snapshot after pin");
    assert_eq!(snap2.generation, 2);
    assert_eq!(snap2.rows[0].id, id1);
    assert_eq!(snap2.rows[0].pin.as_deref(), Some(letter.as_str()));

    // Capture new item
    let mock_reader = MockReader::new();
    let event = make_text_event(3, "item-3", &mock_reader);
    worker.attach_reader(Box::new(mock_reader));
    worker
        .send_blocking(event, default_settings())
        .expect("capture item 3");
    let _ = rx.capture_rx.recv_blocking().expect("capture outcome");

    let snap3 = rx
        .snapshot_rx
        .recv_blocking()
        .expect("snapshot after capture");
    assert_eq!(snap3.generation, 3);
    // Pin-to Top: pinned items first (id1), then unpinned with item-3 first
    assert_eq!(snap3.rows[0].id, id1);
    assert_eq!(snap3.rows[1].title, "item-3");

    // Pin_to = Bottom
    let mut bottom_settings = history_settings();
    bottom_settings.pin_to = PinTo::Bottom;
    worker.set_history_settings(bottom_settings);

    let snap4 = rx
        .snapshot_rx
        .recv_blocking()
        .expect("snapshot after settings");
    assert_eq!(snap4.generation, 4);
    // Pinned item must now be at bottom
    assert_eq!(snap4.rows.last().unwrap().id, id1);

    // Pin NotFound publishes nothing
    let not_found_pin = worker.pin_blocking(999_999).expect("pin unknown");
    assert_eq!(not_found_pin, PinOutcome::NotFound);
    assert!(
        rx.snapshot_rx.try_recv().is_err(),
        "NotFound must publish no snapshot"
    );

    // Followed by a mutating command: next snapshot has generation exactly one higher (generation 5)
    // and only yields that command's snapshot, not an extra one
    let unpin_res = worker.unpin_blocking(id1).expect("unpin id1");
    assert!(unpin_res);
    let snap5 = rx
        .snapshot_rx
        .recv_blocking()
        .expect("snapshot after unpin");
    assert_eq!(snap5.generation, 5);
    assert!(
        rx.snapshot_rx.try_recv().is_err(),
        "must yield only that command's snapshot, not an extra one"
    );

    worker.stop_and_join();
}

/// Criterion 3(e):
/// With pin alphabet sent from shortcuts <Alt>b, <Alt>BackSpace, <Control>space:
/// nineteen pins never use 'b' or the Edit key's 'e' (TASK-2.3.4-R7) and may use 'p'.
#[test]
fn test_3e_pin_alphabet_excludes_reserved() {
    let temp_dir = TempDir::new().expect("temp dir");
    let alphabet = pin_alphabet(&["<Alt>b", "<Alt>BackSpace", "<Control>space"]);
    assert!(!alphabet.contains(&'b'));
    assert!(alphabet.contains(&'p'));
    assert!(!alphabet.contains(&'e'));

    let mut ids = Vec::new();
    for i in 0..19 {
        ids.push(add_fixture_item(
            temp_dir.path(),
            &format!("alphabet-item-{i}"),
        ));
    }

    let (worker, _rx) = create_worker(temp_dir.path(), history_settings());
    worker.set_pin_alphabet(alphabet.clone());

    let mut assigned_letters = Vec::new();
    for id in ids {
        let outcome = worker.pin_blocking(id).expect("pin item");
        if let PinOutcome::Pinned(letter) = outcome {
            let ch = letter.chars().next().expect("letter char");
            assert_ne!(ch, 'b', "letter 'b' must never be assigned");
            assert_ne!(ch, 'e', "letter 'e' belongs to Alt+E");
            assigned_letters.push(ch);
        } else {
            panic!("expected Pinned outcome");
        }
    }

    assert_eq!(assigned_letters.len(), 19);
    worker.stop_and_join();
}

/// Criterion 3(f):
/// Edit answers Saved for an alias on a text item and Refused(ImageAlias) on an image item,
/// and the snapshot after the first shows the alias as the title.
#[test]
fn test_3f_edit_text_alias_and_refuse_image_alias() {
    let temp_dir = TempDir::new().expect("temp dir");
    let text_id = add_fixture_item(temp_dir.path(), "original-text");

    let mock_reader = MockReader::new();
    let img_bytes = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]; // Minimal PNG magic
    let img_event = make_image_event(10, img_bytes, &mock_reader);

    let (worker, rx) = create_worker(temp_dir.path(), history_settings());
    worker.attach_reader(Box::new(mock_reader));
    worker
        .send_blocking(img_event, default_settings())
        .expect("send image capture");
    let (outcome, _) = rx.capture_rx.recv_blocking().expect("capture outcome");
    let img_id = match outcome {
        CaptureOutcome::Stored { id, .. } => id,
        _ => panic!("expected stored image"),
    };

    // Drain initial snapshots
    while rx.snapshot_rx.try_recv().is_ok() {}

    // Edit text item with alias
    let edit_outcome = worker
        .edit_blocking(
            text_id,
            Edit {
                alias: Some("my-custom-alias".to_string()),
                ..Default::default()
            },
            true,
            "Image".to_string(),
        )
        .expect("edit text");
    assert_eq!(edit_outcome, EditOutcome::Saved);

    // Snapshot shows alias as title
    let snap = rx.snapshot_rx.recv_blocking().expect("snapshot after edit");
    let text_row = snap
        .rows
        .iter()
        .find(|r| r.id == text_id)
        .expect("text row found");
    assert_eq!(text_row.title, "my-custom-alias");

    // Edit image item with alias -> Refused(ImageAlias)
    let img_edit = worker
        .edit_blocking(
            img_id,
            Edit {
                alias: Some("invalid-img-alias".to_string()),
                ..Default::default()
            },
            true,
            "Image".to_string(),
        )
        .expect("edit image");
    assert_eq!(img_edit, EditOutcome::Refused(Reason::ImageAlias));

    worker.stop_and_join();
}

/// Criterion 3(g):
/// The reader does not sweep and does not write:
/// a blob file written with write_blob and not referenced by any row still exists after reader's first request;
/// an INSERT through the reader's connection fails;
/// LoadItem and ReadContent return the stored item and bytes.
#[test]
fn test_3g_reader_no_sweep_and_no_writes() {
    let temp_dir = TempDir::new().expect("temp dir");
    let id = add_fixture_item(temp_dir.path(), "sample-data");

    let (worker, rx) = create_worker(temp_dir.path(), history_settings());
    // Wait until worker store is ready and startup sweep has finished
    let _ = rx.snapshot_rx.recv_blocking().expect("initial snapshot");

    // Write unreferenced orphan blob AFTER worker starts, so worker startup sweep doesn't clean it
    let orphan_bytes = b"orphan-data-must-survive";
    let orphan_hash = [0xabu8; 32];
    write_blob(temp_dir.path(), &orphan_hash, orphan_bytes).expect("write orphan blob");
    let orphan_file = blob_path(temp_dir.path(), &orphan_hash);
    assert!(orphan_file.exists(), "orphan file must exist initially");

    let reader = worker.reader();

    // LoadItem request triggers reader thread connection opening
    let item = reader
        .load_item_blocking(id, true)
        .expect("load item")
        .expect("item exists");
    assert_eq!(item.id, id);
    assert_eq!(item.contents[0].value, Some(b"sample-data".to_vec()));

    // ReadContent
    let bytes = reader
        .read_content_blocking(id, "text/plain;charset=utf-8")
        .expect("read content");
    assert_eq!(bytes, b"sample-data");

    // Verify orphan was not swept
    assert!(
        orphan_file.exists(),
        "reader must not sweep orphan blobs (TASK-2.3.1 / database-schema.md)"
    );

    // Verify INSERT fails on reader connection
    let write_res = reader.execute_for_test(
        "INSERT INTO items (id, first_copied_at, last_copied_at, number_of_copies, title, title_is_alias) \
         VALUES (9999, 1, 1, 1, 'forbidden', 0)",
    );
    assert!(
        write_res.is_err(),
        "INSERT through reader connection must fail due to query_only pragma"
    );

    worker.stop_and_join();
}

/// Criterion 3(h):
/// Checkpoint retry: with a separate connection holding BEGIN; SELECT count(*) FROM items;,
/// ClearAll answers within 1 s with Checkpoint::Busy; after that connection commits and reader-finished
/// notice is sent, the -wal file is 0 bytes within 1 s and contains no canary string.
#[test]
fn test_3h_checkpoint_retry_after_reader_finished() {
    let temp_dir = TempDir::new().expect("temp dir");
    let canary = "CANARY_SECRET_STRING_TO_BE_CLEARED";

    let (worker, rx) = create_worker(temp_dir.path(), history_settings());
    let _ = rx.snapshot_rx.recv_blocking().expect("initial snapshot");

    // Open separate connection holding open read transaction
    let store_shared = Store::open_in_shared(temp_dir.path()).expect("open shared store");
    store_shared
        .connection()
        .execute_batch("BEGIN; SELECT count(*) FROM items;")
        .expect("begin read transaction");

    // While reader holds read transaction, capture an item with the canary via the worker.
    // This writes the canary into the WAL file while WAL checkpoint is blocked by the reader.
    let mock_reader = MockReader::new();
    let event = make_text_event(1, canary, &mock_reader);
    worker.attach_reader(Box::new(mock_reader));
    worker
        .send_blocking(event, default_settings())
        .expect("capture canary item");
    let _ = rx.capture_rx.recv_blocking().expect("capture outcome");
    let _ = rx
        .snapshot_rx
        .recv_blocking()
        .expect("snapshot after capture");

    // Verify WAL file exists and contains the canary bytes
    let wal_path = temp_dir.path().join("history.sqlite3-wal");
    assert!(
        wal_path.exists(),
        "WAL file must exist after capture while reader transaction is open"
    );
    let wal_bytes_before = fs::read(&wal_path).expect("read wal");
    assert!(
        wal_bytes_before
            .windows(canary.len())
            .any(|w| w == canary.as_bytes()),
        "WAL must contain canary before clear_all"
    );

    let start = Instant::now();
    let clear_res = worker.clear_all_blocking().expect("clear all");
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "clear_all must answer within 1s without stalling"
    );
    assert_eq!(
        clear_res,
        ClearOutcome {
            checkpoint: Checkpoint::Busy
        }
    );

    // Commit transaction on the other connection
    store_shared
        .connection()
        .execute_batch("COMMIT;")
        .expect("commit transaction");

    // Notify reader finished to trigger checkpoint retry
    worker.notify_reader_finished();

    // Check WAL file shrinks to 0 bytes and canary is absent
    let retry_start = Instant::now();
    let mut wal_cleaned = false;

    while retry_start.elapsed() < Duration::from_secs(1) {
        if let Ok(metadata) = fs::metadata(&wal_path) {
            if metadata.len() == 0 {
                wal_cleaned = true;
                break;
            }
        } else {
            // WAL file might have been removed completely
            wal_cleaned = true;
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }

    assert!(wal_cleaned, "-wal file must be 0 bytes within 1 s");

    // Neither the WAL nor the database file keeps the canary.
    assert!(
        !on_disk(temp_dir.path(), canary),
        "the cleared canary is still on disk"
    );

    worker.stop_and_join();
}

/// True when `needle` appears in the database file or its WAL.
fn on_disk(dir: &Path, needle: &str) -> bool {
    ["history.sqlite3", "history.sqlite3-wal"]
        .iter()
        .any(|name| {
            fs::read(dir.join(name))
                .is_ok_and(|bytes| bytes.windows(needle.len()).any(|w| w == needle.as_bytes()))
        })
}

/// Captures `text` through the worker and returns the stored id.
fn capture_text(worker: &StoreWorkerHandle, rx: &StoreWorkerReceivers, text: &str) -> i64 {
    let mock_reader = MockReader::new();
    let event = make_text_event(1, text, &mock_reader);
    worker.attach_reader(Box::new(mock_reader));
    worker
        .send_blocking(event, default_settings())
        .expect("capture");
    match rx.capture_rx.recv_blocking().expect("capture outcome").0 {
        CaptureOutcome::Stored { id, .. } => id,
        other => panic!("expected a stored item, got {other:?}"),
    }
}

/// §16.4 / C-004: a single Delete takes the item's bytes out of the database and the WAL at
/// once, not at a later checkpoint (M2 milestone security review M1).
#[test]
fn a_deleted_item_leaves_neither_the_database_nor_the_wal() {
    let temp_dir = TempDir::new().expect("temp dir");
    let secret = "DELETED_SECRET_CANARY_8c1f";
    let (worker, rx) = create_worker(temp_dir.path(), history_settings());
    let _ = rx.snapshot_rx.recv_blocking().expect("initial snapshot");
    let id = capture_text(&worker, &rx, secret);
    assert!(
        on_disk(temp_dir.path(), secret),
        "the canary is stored first"
    );

    assert!(worker.delete_blocking(id).expect("delete"));
    assert!(
        !on_disk(temp_dir.path(), secret),
        "the deleted text is still on disk"
    );
    worker.stop_and_join();
}

/// An item the trim drops leaves the WAL too, once no capture waits (C-099).
#[test]
fn a_trimmed_item_leaves_neither_the_database_nor_the_wal() {
    let temp_dir = TempDir::new().expect("temp dir");
    let secret = "TRIMMED_SECRET_CANARY_2b7e";
    let settings = HistorySettings {
        history_size: 1,
        ..history_settings()
    };
    let (worker, rx) = create_worker(temp_dir.path(), settings);
    let _ = rx.snapshot_rx.recv_blocking().expect("initial snapshot");
    capture_text(&worker, &rx, secret);
    assert!(
        on_disk(temp_dir.path(), secret),
        "the canary is stored first"
    );

    capture_text(&worker, &rx, "the next copy");
    let deadline = Instant::now() + Duration::from_secs(1);
    while on_disk(temp_dir.path(), secret) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        !on_disk(temp_dir.path(), secret),
        "the trimmed text is still on disk"
    );
    worker.stop_and_join();
}

/// The same for an edit that replaces an item's text.
#[test]
fn an_edited_item_leaves_no_old_text_on_disk() {
    let temp_dir = TempDir::new().expect("temp dir");
    let secret = "EDITED_SECRET_CANARY_51d0";
    let (worker, rx) = create_worker(temp_dir.path(), history_settings());
    let _ = rx.snapshot_rx.recv_blocking().expect("initial snapshot");
    let id = capture_text(&worker, &rx, secret);

    let outcome = worker
        .edit_blocking(
            id,
            Edit {
                content: Some("replacement text".to_string()),
                ..Default::default()
            },
            true,
            "Image".to_string(),
        )
        .expect("edit");
    assert_eq!(outcome, EditOutcome::Saved);
    assert!(
        !on_disk(temp_dir.path(), secret),
        "the edited-away text is still on disk"
    );
    worker.stop_and_join();
}

/// Criterion 3(i):
/// A command while the store cannot open (data directory made unreadable) answers Err,
/// and after the directory is restored the next command succeeds — worker did not exit.
#[test]
fn test_3i_unreadable_data_dir_recovers_without_worker_exit() {
    use std::os::unix::fs::PermissionsExt;

    let temp_dir = TempDir::new().expect("temp dir");
    let parent = temp_dir.path().join("unreadable_parent");
    fs::create_dir(&parent).expect("create parent");
    let data_dir = parent.join("coppy");

    // Make parent unreadable so path resolution fails with EACCES
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o000)).expect("chmod 000");

    let (worker, _rx) = create_worker(&data_dir, history_settings());

    // Command while store cannot open answers Err
    let err_pin = worker.pin_blocking(1);
    assert!(
        err_pin.is_err(),
        "command while store cannot open must return Err"
    );

    // Restore permissions on parent
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o755)).expect("restore permissions");

    // Next command succeeds: worker did not exit!
    let next_pin = worker.pin_blocking(1);
    assert!(
        next_pin.is_ok(),
        "worker must recover and process command after permissions restored"
    );

    worker.stop_and_join();
}

/// Criterion 4:
/// A debug-build unit test calls the command executor from a thread not named `coppy-store`
/// and panics (#[should_panic]). Skipped in release builds (#[cfg(debug_assertions)]).
#[test]
#[cfg(debug_assertions)]
#[should_panic(expected = "Store commands must only execute on the coppy-store thread")]
fn test_criterion_4_execute_command_panics_on_wrong_thread() {
    let temp_dir = TempDir::new().expect("temp dir");
    let mut history =
        History::open(temp_dir.path(), SystemClock, history_settings()).expect("open history");
    let _ = execute_command(&mut history, StoreCommand::Pin(1), &[]);
}

/// Criterion 2:
/// Reproduces the E1 slowdown mechanism: redundant set_history_settings calls do not trigger duplicate
/// snapshot publications, and sequential captures with redundant settings updates do not blow up generation.
#[test]
fn test_e1_regression_redundant_settings_do_not_republish_snapshots() {
    let temp_dir = TempDir::new().expect("temp dir");
    let init_settings = history_settings();
    let (worker, rx) = create_worker(temp_dir.path(), init_settings.clone());
    let snap1 = rx.snapshot_rx.recv_blocking().expect("initial snapshot");
    assert_eq!(snap1.generation, 1);

    // Call set_history_settings with unchanged settings multiple times
    for _ in 0..5 {
        worker.set_history_settings(init_settings.clone());
    }

    // No extra snapshots should be published because settings did not change!
    thread::sleep(Duration::from_millis(50));
    assert!(
        rx.snapshot_rx.try_recv().is_err(),
        "redundant set_history_settings must not publish snapshots (E1 regression)"
    );

    // Sequential captures while redundantly calling set_history_settings before each
    for i in 1..=10 {
        worker.set_history_settings(init_settings.clone());
        let text = format!("item-{i}");
        let (event_reader, event) = {
            let r = MockReader::new();
            let ev = make_text_event(i as u64, &text, &r);
            (r, ev)
        };
        worker.attach_reader(Box::new(event_reader));
        worker
            .send_blocking(event, default_settings())
            .expect("send capture");

        let (outcome, _) = rx.capture_rx.recv_blocking().expect("capture rx");
        assert!(matches!(outcome, CaptureOutcome::Stored { .. }));

        let snap = rx.snapshot_rx.recv_blocking().expect("snapshot rx");
        // Generation must be exactly 1 + i, not 1 + 2*i
        assert_eq!(snap.generation, 1 + i as u64);
        assert!(rx.snapshot_rx.try_recv().is_err());
    }

    worker.stop_and_join();
}

/// TASK-3.2.1: `show-special-symbols` rebuilds only non-alias, non-image titles and publishes
/// the changed snapshot from the writer thread.
#[test]
fn regenerate_titles_skips_aliases_and_images_and_publishes_a_snapshot() {
    let temp_dir = TempDir::new().expect("temp dir");
    let mut history = History::open(temp_dir.path(), SystemClock, history_settings()).unwrap();
    let normal = history
        .add(NewItem {
            contents: vec![Content {
                mime_type: "text/plain;charset=utf-8".to_string(),
                bytes: b"   foo   ".to_vec(),
            }],
            first_copied_at: 1,
            last_copied_at: 1,
            number_of_copies: 1,
            title: "   foo   ".to_string(),
            title_is_alias: false,
            application: None,
            pin: None,
        })
        .unwrap()
        .id;
    let alias = history
        .add(NewItem {
            contents: vec![Content {
                mime_type: "text/plain;charset=utf-8".to_string(),
                bytes: b"alias source".to_vec(),
            }],
            first_copied_at: 2,
            last_copied_at: 2,
            number_of_copies: 1,
            title: "Kept alias".to_string(),
            title_is_alias: true,
            application: None,
            pin: None,
        })
        .unwrap()
        .id;
    let image = history
        .add(NewItem {
            contents: vec![Content {
                mime_type: "image/png".to_string(),
                bytes: b"not decoded".to_vec(),
            }],
            first_copied_at: 3,
            last_copied_at: 3,
            number_of_copies: 1,
            title: "Image · 1×1".to_string(),
            title_is_alias: false,
            application: None,
            pin: None,
        })
        .unwrap()
        .id;
    drop(history);

    let (worker, rx) = create_worker(temp_dir.path(), history_settings());
    let before = rx.snapshot_rx.recv_blocking().unwrap();
    assert_eq!(worker.regenerate_titles_blocking(true).unwrap(), 1);
    let after = rx.snapshot_rx.recv_blocking().unwrap();
    assert!(after.generation > before.generation);
    let title = |id| {
        worker
            .reader()
            .load_item_blocking(id, false)
            .unwrap()
            .unwrap()
            .title
    };
    assert_eq!(title(normal), "···foo···");
    assert_eq!(title(alias), "Kept alias");
    assert_eq!(title(image), "Image · 1×1");
    worker.stop_and_join();
}

/// TASK-3.2.3: the worker reports a recovered set-aside store at start-up and `None` after
/// `DeleteSetAside`.
#[test]
fn the_worker_reports_and_deletes_a_set_aside_store() {
    let temp_dir = TempDir::new().expect("temp dir");
    std::fs::write(temp_dir.path().join("history.sqlite3"), b"corrupt").unwrap();
    let (worker, rx) = create_worker(temp_dir.path(), history_settings());
    let set_aside = rx
        .set_aside_rx
        .recv_blocking()
        .expect("start-up set-aside report");
    let set_aside = set_aside.expect("a recovered store must be reported");
    assert!(set_aside.exists());
    assert!(worker.delete_set_aside_blocking().unwrap() >= 1);
    assert!(!set_aside.exists());
    assert_eq!(rx.set_aside_rx.recv_blocking().unwrap(), None);
    worker.stop_and_join();
}

/// TASK-2.3.1-R2 criterion 3: a reader that cannot open the database answers an error.
#[test]
fn a_reader_without_its_database_answers_an_error() {
    let temp_dir = TempDir::new().expect("temp dir");
    let (worker, rx) = create_worker(temp_dir.path(), history_settings());
    rx.snapshot_rx.recv_blocking().expect("initial snapshot");
    for entry in std::fs::read_dir(temp_dir.path()).expect("list data dir") {
        let path = entry.expect("entry").path();
        if path
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with("history.sqlite3"))
        {
            std::fs::remove_file(&path).expect("remove database file");
        }
    }
    let answer = worker.reader().load_item_blocking(1, false);
    assert!(answer.is_err(), "expected an error, got {answer:?}");
}

/// A KDE reader without a compositor: the capture thread retries, and a read ends the copy as stale
/// instead of holding the store's thread (R-5.1-1, R-5.1-2).
#[cfg(feature = "kde")]
#[test]
fn a_kde_reader_answers_while_its_thread_has_no_compositor() {
    use coppy_desktop::kde::{bridge::SharedActive, capture};
    let temp_dir = TempDir::new().expect("temp dir");
    let (handle, rx) = create_worker(temp_dir.path(), history_settings());
    let capture = capture::start(SharedActive::default()).expect("capture thread");
    let status = capture.status.recv_blocking().expect("a first status");
    if matches!(status, capture::CaptureStatus::Attached { .. }) {
        return; // A real data-control compositor is running this suite.
    }
    handle.attach_kde_reader(capture.reader());
    let started = Instant::now();
    let event = make_text_event(7, "never read", &MockReader::new());
    handle
        .event_sender()
        .send_blocking(event, default_settings())
        .expect("send");
    let (outcome, _) = rx.capture_rx.recv_blocking().expect("capture outcome");
    assert!(
        matches!(outcome, CaptureOutcome::Aborted { .. }),
        "{outcome:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(1));
}
