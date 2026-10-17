//! Store byte-budget enforcement (`max_bytes`, `STORE_BYTES_CEILING`) on `add` and `History::open`
//! (§4.4, §5.4, §5.13 D22, C-017; TASK-2.1.5).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use linuxxy_core::clock::Clock;
use linuxxy_core::content::{Content, NewItem};
use linuxxy_core::order::{PinTo, SortBy};
use linuxxy_core::store::{History, HistorySettings, STORE_BYTES_CEILING, blobs};

const TEXT_PLAIN_STORED: &str = "text/plain;charset=utf-8";

struct TestClock(i64);

impl Clock for TestClock {
    fn now_ms(&self) -> i64 {
        self.0
    }
}

#[derive(Clone, Default)]
struct LogBuffer(Arc<Mutex<Vec<u8>>>);

struct LogWriter(Arc<Mutex<Vec<u8>>>);

impl io::Write for LogWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogBuffer {
    type Writer = LogWriter;

    fn make_writer(&'a self) -> Self::Writer {
        LogWriter(self.0.clone())
    }
}

static LOG_BUF: OnceLock<LogBuffer> = OnceLock::new();
static LOG_LOCK: Mutex<()> = Mutex::new(());

fn init_logs() -> LogBuffer {
    LOG_BUF
        .get_or_init(|| {
            let buf = LogBuffer::default();
            let subscriber = tracing_subscriber::fmt()
                .with_max_level(tracing_subscriber::filter::LevelFilter::WARN)
                .with_writer(buf.clone())
                .with_ansi(false)
                .finish();
            let _ = tracing::subscriber::set_global_default(subscriber);
            tracing::callsite::rebuild_interest_cache();
            buf
        })
        .clone()
}

fn open_with_budget(dir: &Path, max_bytes: u64) -> History {
    History::open(
        dir,
        TestClock(1_700_000_000_000),
        HistorySettings {
            history_size: 200,
            max_bytes,
            sort_by: SortBy::LastCopiedAt,
            pin_to: PinTo::Top,
        },
    )
    .unwrap()
}

fn sized_item(title: &str, fill: u8, size: usize, ts: i64, pin: Option<&str>) -> NewItem {
    NewItem {
        application: Some("org.example.App".to_string()),
        first_copied_at: ts,
        last_copied_at: ts,
        number_of_copies: 1,
        pin: pin.map(str::to_string),
        title: title.to_string(),
        title_is_alias: false,
        contents: vec![Content {
            mime_type: TEXT_PLAIN_STORED.to_string(),
            bytes: vec![fill; size],
        }],
    }
}

fn total_stored_bytes(history: &History) -> u64 {
    let sum: i64 = history
        .store()
        .connection()
        .query_row("SELECT COALESCE(SUM(size), 0) FROM contents", [], |row| {
            row.get(0)
        })
        .unwrap();
    u64::try_from(sum).unwrap()
}

#[test]
fn byte_trim_deletes_oldest_unpinned_item_and_sweeps_trimmed_blobs() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    let kib = 1024usize;
    let mut history = open_with_budget(&dir, 250 * kib as u64);

    history
        .add(sized_item("A", b'a', 100 * kib, 1_000, None))
        .unwrap();
    history
        .add(sized_item("B", b'b', 100 * kib, 2_000, None))
        .unwrap();
    history
        .add(sized_item("C", b'c', 100 * kib, 3_000, None))
        .unwrap();

    let items = history.store().load_items(false).unwrap();
    let titles: Vec<&str> = items.iter().map(|i| i.title.as_str()).collect();
    assert_eq!(titles, vec!["B", "C"]);
    assert_eq!(total_stored_bytes(&history), 200 * kib as u64);

    // Also verify blob-backed items (> 256 KiB) have their orphaned blob files swept on byte trim.
    let temp_blob = tempfile::tempdir().unwrap();
    let dir_blob = temp_blob.path().join("linuxxy");
    let mut blob_history = open_with_budget(&dir_blob, 650 * kib as u64);
    let bytes_a = vec![0xAA; 300 * kib];
    let hash_a = *blake3::hash(&bytes_a).as_bytes();
    blob_history
        .add(sized_item("blob-A", 0xAA, 300 * kib, 1_000, None))
        .unwrap();
    assert!(blobs::blob_path(&dir_blob, &hash_a).is_file());

    blob_history
        .add(sized_item("blob-B", 0xBB, 300 * kib, 2_000, None))
        .unwrap();
    blob_history
        .add(sized_item("blob-C", 0xCC, 300 * kib, 3_000, None))
        .unwrap();

    let remaining = blob_history.store().load_items(false).unwrap();
    let remaining_titles: Vec<&str> = remaining.iter().map(|i| i.title.as_str()).collect();
    assert_eq!(remaining_titles, vec!["blob-B", "blob-C"]);
    assert!(
        !blobs::blob_path(&dir_blob, &hash_a).exists(),
        "trimmed blob-A must be swept from blobs/"
    );
}

#[test]
fn pinned_items_count_toward_budget_are_never_deleted_and_warn_once_without_secrets() {
    let _guard = LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let log_buf = init_logs();

    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    let kib = 1024usize;
    let mut history = open_with_budget(&dir, 250 * kib as u64);

    // Add 1 unpinned item (100 KiB), then 2 pinned items (150 KiB each).
    history
        .add(sized_item(
            "SECRET-UNPINNED-CANARY",
            b'u',
            100 * kib,
            1_000,
            None,
        ))
        .unwrap();
    history
        .add(sized_item(
            "SECRET-PIN-B-CANARY",
            b'b',
            150 * kib,
            2_000,
            Some("b"),
        ))
        .unwrap();

    log_buf.0.lock().unwrap().clear();
    history
        .add(sized_item(
            "SECRET-PIN-C-CANARY",
            b'c',
            150 * kib,
            3_000,
            Some("c"),
        ))
        .unwrap();

    let items = history.store().load_items(false).unwrap();
    assert_eq!(
        items.len(),
        2,
        "unpinned item was deleted; both pinned items remain"
    );
    assert!(items.iter().all(|i| i.pin.is_some()));
    assert_eq!(total_stored_bytes(&history), 300 * kib as u64);

    let logs = String::from_utf8_lossy(&log_buf.0.lock().unwrap()).into_owned();
    assert_eq!(
        logs.matches("history exceeds byte budget").count(),
        1,
        "expected exactly one warn log, got:\n{logs}"
    );
    assert!(logs.contains(&format!("total_bytes={}", 300 * kib)));
    assert!(logs.contains(&format!("budget_bytes={}", 250 * kib)));
    assert!(!logs.contains("SECRET-"));
}

#[test]
fn single_oversized_unpinned_item_is_kept_by_its_own_add_and_warns_once() {
    let _guard = LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let log_buf = init_logs();

    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    let kib = 1024usize;
    let mut history = open_with_budget(&dir, 250 * kib as u64);

    log_buf.0.lock().unwrap().clear();
    let outcome = history
        .add(sized_item(
            "OVERSIZED-SECRET-CANARY",
            b'z',
            300 * kib,
            1_000,
            None,
        ))
        .unwrap();

    let items = history.store().load_items(false).unwrap();
    assert_eq!(
        items.len(),
        1,
        "newly added item must not be deleted by its own byte trim"
    );
    assert_eq!(items[0].id, outcome.id);
    assert_eq!(total_stored_bytes(&history), 300 * kib as u64);

    let logs = String::from_utf8_lossy(&log_buf.0.lock().unwrap()).into_owned();
    assert_eq!(logs.matches("history exceeds byte budget").count(), 1);
    assert!(!logs.contains("OVERSIZED-SECRET-CANARY"));
}

#[test]
fn max_bytes_above_four_gib_is_clamped_to_store_bytes_ceiling() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    let ten_gib = 10 * 1024 * 1024 * 1024u64;
    let mut history = open_with_budget(&dir, ten_gib);

    let first = history
        .add(sized_item("first", b'a', 16, 1_000, None))
        .unwrap();
    // Set the first item's recorded byte size to STORE_BYTES_CEILING (4 GiB) so adding a second
    // item pushes total_bytes above 4 GiB while staying well below the unclamped 10 GiB setting.
    history
        .store()
        .connection()
        .execute(
            "UPDATE contents SET size = ?1 WHERE item_id = ?2",
            rusqlite::params![STORE_BYTES_CEILING as i64, first.id],
        )
        .unwrap();

    let second = history
        .add(sized_item("second", b'b', 16, 2_000, None))
        .unwrap();
    let items = history.store().load_items(false).unwrap();
    assert_eq!(
        items.len(),
        1,
        "max_bytes must clamp to STORE_BYTES_CEILING (4 GiB) and trim the first item"
    );
    assert_eq!(items[0].id, second.id);
}

#[test]
fn startup_open_trims_to_lowered_max_bytes_and_respects_sort_by() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    let kib = 1024usize;
    {
        let mut history = open_with_budget(&dir, 500 * kib as u64);
        let mut many = sized_item("many-copies", b'm', 100 * kib, 1_000, None);
        many.number_of_copies = 10;
        history.add(many).unwrap();

        let mut few = sized_item("few-copies", b'f', 100 * kib, 2_000, None);
        few.number_of_copies = 1;
        history.add(few).unwrap();

        let mut mid = sized_item("mid-copies", b'd', 100 * kib, 3_000, None);
        mid.number_of_copies = 5;
        history.add(mid).unwrap();
    }

    // Reopen with SortBy::NumberOfCopies and max_bytes = 250 KiB: "few-copies" (the tail in
    // NumberOfCopies order) must be trimmed at start-up.
    let history = History::open(
        &dir,
        TestClock(1_700_000_000_000),
        HistorySettings {
            history_size: 200,
            max_bytes: 250 * kib as u64,
            sort_by: SortBy::NumberOfCopies,
            pin_to: PinTo::Top,
        },
    )
    .unwrap();

    let summaries = history.summaries().unwrap();
    let titles: Vec<&str> = summaries.iter().map(|s| s.title.as_str()).collect();
    assert_eq!(titles, vec!["many-copies", "mid-copies"]);
}

// A timing report, not a gate (Phase-2.1 test review). Run with `-- --ignored`.
#[test]
#[ignore = "timing report; run with --ignored"]
fn sum_contents_size_on_10020_items_takes_under_two_milliseconds() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    let history = open_with_budget(&dir, STORE_BYTES_CEILING);
    let conn = history.store().connection();

    conn.execute_batch("BEGIN IMMEDIATE").unwrap();
    for id in 1..=10_020i64 {
        let pin: Option<&str> = if id <= 20 { Some("b") } else { None };
        conn.execute(
            "INSERT INTO items (id, application, first_copied_at, last_copied_at, number_of_copies, pin, title, title_is_alias)
             VALUES (?1, 'app', ?1, ?1, 1, ?2, 't', 0)",
            rusqlite::params![id, pin],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO contents (item_id, mime_type, hash, size, value)
             VALUES (?1, 'text/plain;charset=utf-8', ?2, 512, NULL)",
            rusqlite::params![id, [0u8; 32].as_slice()],
        )
        .unwrap();
    }
    conn.execute_batch("COMMIT").unwrap();

    let mut samples_ns = Vec::with_capacity(100);
    for _ in 0..100 {
        let start = Instant::now();
        let sum: i64 = conn
            .query_row("SELECT COALESCE(SUM(size), 0) FROM contents", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(sum, 10_020 * 512);
        samples_ns.push(start.elapsed().as_nanos() as u64);
    }
    samples_ns.sort_unstable();
    let median_ns = samples_ns[50];
    eprintln!(
        "SUM(contents.size) over 10,020 rows: median={}µs ({}ns), p95={}µs",
        median_ns / 1_000,
        median_ns,
        samples_ns[95] / 1_000
    );
    let limit_ns = if cfg!(debug_assertions) {
        10_000_000
    } else {
        2_000_000
    };
    assert!(
        median_ns <= limit_ns,
        "median SUM(size) query {}ns exceeded {}ns budget",
        median_ns,
        limit_ns
    );
}

// Phase-2.1 test review 3: a budget lowered through `set_settings` applies at the next add.
#[test]
fn lowering_max_bytes_with_set_settings_trims_at_the_next_add() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    let kib = 1024usize;
    let mut history = open_with_budget(&dir, 500 * kib as u64);
    for (n, ts) in [(b'1', 1_000), (b'2', 2_000), (b'3', 3_000)] {
        history
            .add(sized_item("item", n, 100 * kib, ts, None))
            .unwrap();
    }
    assert_eq!(history.store().load_items(false).unwrap().len(), 3);

    history.set_settings(HistorySettings {
        history_size: 200,
        max_bytes: 250 * kib as u64,
        sort_by: SortBy::LastCopiedAt,
        pin_to: PinTo::Top,
    });
    history
        .add(sized_item("newest", b'4', 100 * kib, 4_000, None))
        .unwrap();

    let mut kept: Vec<i64> = history
        .store()
        .load_items(false)
        .unwrap()
        .iter()
        .map(|item| item.last_copied_at)
        .collect();
    kept.sort_unstable();
    assert_eq!(kept, vec![3_000, 4_000], "the two oldest went");
    assert!(total_stored_bytes(&history) <= 250 * kib as u64);
}

// Phase-2.1 test review 4: pins alone over budget, then an unpinned add — the new item stays.
#[test]
fn unpinned_add_is_kept_when_pins_alone_exceed_the_budget() {
    let _guard = LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let log_buf = init_logs();
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    let kib = 1024usize;
    let mut history = open_with_budget(&dir, 250 * kib as u64);
    history
        .add(sized_item("pin-b", b'b', 150 * kib, 1_000, Some("b")))
        .unwrap();
    history
        .add(sized_item("pin-c", b'c', 150 * kib, 2_000, Some("c")))
        .unwrap();

    log_buf.0.lock().unwrap().clear();
    let outcome = history
        .add(sized_item(
            "UNPINNED-SECRET-CANARY",
            b'u',
            10 * kib,
            3_000,
            None,
        ))
        .unwrap();

    let items = history.store().load_items(false).unwrap();
    assert_eq!(items.len(), 3);
    assert!(
        items
            .iter()
            .any(|item| item.id == outcome.id && item.pin.is_none())
    );
    let logs = String::from_utf8_lossy(&log_buf.0.lock().unwrap()).into_owned();
    assert_eq!(logs.matches("history exceeds byte budget").count(), 1);
    assert!(!logs.contains("UNPINNED-SECRET-CANARY"));
}

// Phase-2.1 security review L3: one negative size must not switch the budget off.
#[test]
fn a_negative_size_row_does_not_disable_the_budget() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    let kib = 1024usize;
    let mut history = open_with_budget(&dir, 250 * kib as u64);
    history
        .add(sized_item("damaged", b'd', 10, 1_000, None))
        .unwrap();
    history
        .store()
        .connection()
        .execute("UPDATE contents SET size = -999999999", [])
        .unwrap();
    for (n, ts) in [(b'1', 2_000), (b'2', 3_000), (b'3', 4_000)] {
        history
            .add(sized_item("item", n, 100 * kib, ts, None))
            .unwrap();
    }
    assert!(
        total_stored_bytes(&history) <= 250 * kib as u64,
        "the budget still trimmed"
    );
}
