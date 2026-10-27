//! Clear, clear all, checkpointing, corrupt-database recovery and write failures (TASK-1.1.4).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::{Seek, SeekFrom, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use linuxxy_core::clock::Clock;
use linuxxy_core::content::{Content, NewItem};
use linuxxy_core::order::{PinTo, SortBy};
use linuxxy_core::store::{Checkpoint, History, HistorySettings, Store, StoreError, blobs};

/// 2023-11-14 22:13:20 UTC — fixed so the set-aside names are checkable (TASK-1.1.4).
const FIXED_NOW_MS: i64 = 1_700_000_000_000;
const FIXED_DATE: &str = "2023-11-14";

struct TestClock(i64);

impl Clock for TestClock {
    fn now_ms(&self) -> i64 {
        self.0
    }
}

fn open(dir: &Path) -> History {
    History::open(
        dir,
        TestClock(FIXED_NOW_MS),
        HistorySettings {
            history_size: 200,
            max_bytes: 1024 * 1_048_576,
            sort_by: SortBy::LastCopiedAt,
            pin_to: PinTo::Top,
        },
    )
    .unwrap()
}

fn text_item(text: &str, last_copied_at: i64) -> NewItem {
    NewItem {
        application: Some("org.example.App".to_string()),
        first_copied_at: last_copied_at,
        last_copied_at,
        number_of_copies: 1,
        pin: None,
        title: text.to_string(),
        title_is_alias: false,
        contents: vec![Content {
            mime_type: "text/plain;charset=utf-8".to_string(),
            bytes: text.as_bytes().to_vec(),
        }],
    }
}

fn blob_item(text: &str, last_copied_at: i64, payload: &[u8]) -> NewItem {
    let mut item = text_item(text, last_copied_at);
    item.contents.push(Content {
        mime_type: "application/x-big".to_string(),
        bytes: payload.to_vec(),
    });
    item
}

fn pinned_item(text: &str, letter: &str, last_copied_at: i64) -> NewItem {
    let mut item = text_item(text, last_copied_at);
    item.pin = Some(letter.to_string());
    item
}

fn blob_file(dir: &Path, bytes: &[u8]) -> PathBuf {
    let hex = blake3::hash(bytes).to_hex().to_string();
    dir.join("blobs").join(&hex[..2]).join(&hex)
}

fn blob_files(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for fan_out in std::fs::read_dir(dir.join("blobs")).unwrap() {
        let fan_out = fan_out.unwrap();
        if fan_out.file_type().unwrap().is_dir() {
            for file in std::fs::read_dir(fan_out.path()).unwrap() {
                files.push(file.unwrap().path());
            }
        }
    }
    files
}

fn wal_len(dir: &Path) -> u64 {
    std::fs::metadata(dir.join("history.sqlite3-wal"))
        .unwrap()
        .len()
}

fn pin_order_of(history: &History) -> Option<String> {
    history
        .store()
        .connection()
        .query_row(
            "SELECT value FROM meta WHERE key = 'pin_order'",
            [],
            |row| row.get(0),
        )
        .ok()
}

fn item_count(store: &Store) -> i64 {
    store
        .connection()
        .query_row("SELECT COUNT(*) FROM items", [], |row| row.get(0))
        .unwrap()
}

fn content_count(store: &Store) -> i64 {
    store
        .connection()
        .query_row("SELECT COUNT(*) FROM contents", [], |row| row.get(0))
        .unwrap()
}

fn checkpoint(history: &History) {
    let _: (i64, i64, i64) = history
        .store()
        .connection()
        .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .unwrap();
}

fn has_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

fn corrupt_files(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains(".corrupt-"))
        .collect()
}

#[test]
fn clear_deletes_the_unpinned_items_and_checkpoints() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    let mut history = open(&dir);

    history.add(pinned_item("pin b", "b", 1_000)).unwrap();
    history.add(pinned_item("pin c", "c", 2_000)).unwrap();
    history
        .store()
        .connection()
        .execute(
            "INSERT INTO meta (key, value) VALUES ('pin_order', '[\"b\",\"c\"]')",
            [],
        )
        .unwrap();
    let payload = vec![0x42; 300_000];
    history
        .add(blob_item("blob item", 3_000, &payload))
        .unwrap();
    history.add(text_item("plain unpinned", 4_000)).unwrap();

    history.clear().unwrap();

    let items = history.store().load_items(false).unwrap();
    assert_eq!(items.len(), 2);
    assert!(items.iter().all(|item| item.pin.is_some()));
    assert_eq!(pin_order_of(&history).as_deref(), Some("[\"b\",\"c\"]"));
    assert!(
        !blob_file(&dir, &payload).exists(),
        "the cleared item's blob is swept"
    );
    assert_eq!(wal_len(&dir), 0, "TRUNCATE leaves the WAL empty");
}

#[test]
fn clear_all_empties_items_and_pin_order() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    let mut history = open(&dir);

    history.add(pinned_item("pin b", "b", 1_000)).unwrap();
    let payload = vec![0x43; 300_000];
    history
        .add(blob_item("blob item", 2_000, &payload))
        .unwrap();

    history.clear_all().unwrap();

    let store = history.store();
    assert_eq!(item_count(store), 0);
    assert_eq!(content_count(store), 0);
    assert_eq!(pin_order_of(&history).as_deref(), Some("[]"));
    assert!(blob_files(&dir).is_empty());
    assert_eq!(wal_len(&dir), 0);
}

#[test]
fn cleared_text_does_not_survive_in_the_database_files() {
    const CANARY: &str = "LINUXXY-SECURE-DELETE-CANARY";
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    let mut history = open(&dir);

    history.add(text_item(CANARY, 1_000)).unwrap();
    checkpoint(&history); // put the row into the main file, not just the WAL
    assert!(has_bytes(
        &std::fs::read(dir.join("history.sqlite3")).unwrap(),
        CANARY.as_bytes()
    ));

    history.clear_all().unwrap();

    assert!(
        !has_bytes(
            &std::fs::read(dir.join("history.sqlite3")).unwrap(),
            CANARY.as_bytes()
        ),
        "secure_delete overwrote the freed pages"
    );
    assert!(!has_bytes(
        &std::fs::read(dir.join("history.sqlite3-wal")).unwrap(),
        CANARY.as_bytes()
    ));
}

#[test]
fn a_corrupt_database_is_set_aside_and_a_fresh_store_opens() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    std::fs::create_dir_all(&dir).unwrap();
    // Sidecars are not fabricated here: SQLite removes a stale `-wal`/`-shm` during the failed
    // open, before any rename could see them — the sidecar naming is proven by
    // `store::tests::set_aside_renames_the_sidecars_and_the_blob_directory` (TASK-1.1.4).
    std::fs::write(dir.join("history.sqlite3"), vec![0x5A; 4_096]).unwrap();

    let (store, set_aside) = Store::open_or_recover(&dir, &TestClock(FIXED_NOW_MS)).unwrap();
    let set_aside = set_aside.expect("the corrupt file is set aside");
    assert_eq!(
        set_aside,
        dir.join(format!("history.sqlite3.corrupt-{FIXED_DATE}"))
    );
    assert!(set_aside.is_file());
    assert_eq!(
        std::fs::metadata(&set_aside).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(item_count(&store), 0, "a fresh, empty store opens");
    assert_eq!(corrupt_files(&dir).len(), 1);
}

#[test]
fn a_page_overwritten_in_a_valid_store_is_detected() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    {
        let mut history = open(&dir);
        history
            .add(blob_item("big", 1_000, &vec![0x37; 100_000]))
            .unwrap();
        checkpoint(&history);
    }

    let db = dir.join("history.sqlite3");
    let mut file = std::fs::OpenOptions::new().write(true).open(&db).unwrap();
    file.seek(SeekFrom::Start(8_192)).unwrap();
    file.write_all(&[0xFF; 1_024]).unwrap();
    drop(file);

    let (store, set_aside) = Store::open_or_recover(&dir, &TestClock(FIXED_NOW_MS)).unwrap();
    assert!(set_aside.is_some(), "quick_check detects the broken page");
    assert_eq!(item_count(&store), 0);
}

#[test]
fn a_second_corruption_the_same_day_gets_the_next_name() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("history.sqlite3"), vec![0x11; 4_096]).unwrap();
    let (store, first) = Store::open_or_recover(&dir, &TestClock(FIXED_NOW_MS)).unwrap();
    assert_eq!(
        first.unwrap(),
        dir.join(format!("history.sqlite3.corrupt-{FIXED_DATE}"))
    );
    drop(store);

    std::fs::write(dir.join("history.sqlite3"), vec![0x22; 4_096]).unwrap();
    let (store, second) = Store::open_or_recover(&dir, &TestClock(FIXED_NOW_MS)).unwrap();
    assert_eq!(
        second.unwrap(),
        dir.join(format!("history.sqlite3.corrupt-{FIXED_DATE}.2"))
    );
    assert_eq!(item_count(&store), 0);
}

#[test]
fn a_set_aside_store_takes_its_blobs_with_it() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    let payload = vec![0x64; 300_000];
    {
        let mut history = open(&dir);
        history
            .add(blob_item("with blob", 1_000, &payload))
            .unwrap();
        checkpoint(&history);
    }
    let blob = blob_file(&dir, &payload);
    assert!(blob.is_file());
    std::fs::write(dir.join("history.sqlite3"), vec![0x77; 4_096]).unwrap();

    let (store, set_aside) = Store::open_or_recover(&dir, &TestClock(FIXED_NOW_MS)).unwrap();
    assert!(set_aside.is_some());
    let moved = dir.join(format!("blobs.corrupt-{FIXED_DATE}"));
    assert!(moved.is_dir(), "the blob directory moves with the database");
    let hex = blake3::hash(&payload).to_hex().to_string();
    assert!(
        moved.join(&hex[..2]).join(&hex).is_file(),
        "the blob survives"
    );
    assert!(blob_files(&dir).is_empty(), "the fresh store starts clean");
    drop(store);
}

#[test]
fn a_newer_schema_is_refused_and_never_set_aside() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    std::fs::create_dir_all(&dir).unwrap();
    {
        let connection = rusqlite::Connection::open(dir.join("history.sqlite3")).unwrap();
        connection.pragma_update(None, "user_version", 99).unwrap();
    }

    match Store::open_or_recover(&dir, &TestClock(FIXED_NOW_MS)) {
        Err(StoreError::NewerSchema { found, supported }) => {
            assert_eq!((found, supported), (99, 2));
        }
        Err(other) => panic!("expected NewerSchema, got {other:?}"),
        Ok(_) => panic!("expected NewerSchema, opening succeeded"),
    }

    assert!(dir.join("history.sqlite3").exists());
    assert!(
        corrupt_files(&dir).is_empty(),
        "a downgrade must never rename a user's history"
    );
}

#[test]
fn open_in_reports_corruption_without_repairing() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("history.sqlite3"), vec![0x33; 4_096]).unwrap();

    match Store::open_in(&dir) {
        Err(StoreError::Corrupt { path, .. }) => {
            assert_eq!(path, dir.join("history.sqlite3"));
        }
        Err(other) => panic!("expected Corrupt, got {other:?}"),
        Ok(_) => panic!("expected Corrupt, opening succeeded"),
    }
    assert!(dir.join("history.sqlite3").exists());
    assert!(corrupt_files(&dir).is_empty());
}

#[test]
fn a_disk_full_write_pauses_without_touching_stored_items() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    let mut history = open(&dir);
    history.add(text_item("kept", 1_000)).unwrap();

    let page_count: i64 = history
        .store()
        .connection()
        .query_row("PRAGMA page_count", [], |row| row.get(0))
        .unwrap();
    history
        .store()
        .connection()
        .pragma_update(None, "max_page_count", page_count)
        .unwrap();

    match history.add(text_item(&"x".repeat(20_000), 2_000)) {
        Err(StoreError::Write { .. }) => {}
        other => panic!("expected Write, got {other:?}"),
    }

    let items = history.store().load_items(false).unwrap();
    assert_eq!(items.len(), 1, "stored items are untouched");
    assert_eq!(
        history
            .store()
            .read_content(items[0].id, "text/plain;charset=utf-8")
            .unwrap(),
        b"kept".to_vec()
    );

    history
        .store()
        .connection()
        .pragma_update(None, "max_page_count", 1_073_741_823)
        .unwrap();
    assert!(!history.add(text_item("after", 3_000)).unwrap().merged);
    assert_eq!(history.store().load_items(false).unwrap().len(), 2);
}

#[test]
fn a_read_only_blob_directory_pauses_without_inserting() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    let mut history = open(&dir);
    let blobs = dir.join("blobs");
    std::fs::set_permissions(&blobs, std::fs::Permissions::from_mode(0o500)).unwrap();

    let payload = vec![0x88; 300_000];
    match history.add(blob_item("blocked", 1_000, &payload)) {
        Err(StoreError::Write { .. }) => {}
        other => panic!("expected Write, got {other:?}"),
    }
    assert_eq!(item_count(history.store()), 0, "nothing inserted");

    std::fs::set_permissions(&blobs, std::fs::Permissions::from_mode(0o700)).unwrap();
    history.add(blob_item("allowed", 2_000, &payload)).unwrap();
    assert_eq!(item_count(history.store()), 1);
}

#[test]
fn a_fresh_database_never_sweeps_blobs_it_did_not_create() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    let payload = vec![7u8; 300_000];
    {
        let mut history = open(&dir);
        history.add(blob_item("big", 1_000, &payload)).unwrap();
    }
    // The database is gone (moved by the user, or a set-aside interrupted after `blobs/` but
    // before the database); its blobs must survive the next open (Phase-1.1 review, C-009).
    for name in [
        "history.sqlite3",
        "history.sqlite3-wal",
        "history.sqlite3-shm",
    ] {
        let _ = std::fs::remove_file(dir.join(name));
    }
    let history = open(&dir);

    assert_eq!(item_count(history.store()), 0);
    assert!(blob_file(&dir, &payload).is_file());
}

#[test]
fn secure_delete_reads_back_on() {
    let temp = tempfile::tempdir().unwrap();
    let history = open(&temp.path().join("linuxxy"));
    let on: i64 = history
        .store()
        .connection()
        .query_row("PRAGMA secure_delete", [], |row| row.get(0))
        .unwrap();
    assert_eq!(on, 1);
}

#[test]
fn blob_mode_and_fan_out_dir_mode_are_repaired_on_open_and_duplicate_write_blob() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    let payload = vec![0xA5; 300_000];
    let hash = *blake3::hash(&payload).as_bytes();
    let blob = blob_file(&dir, &payload);
    let fan_out = blob.parent().unwrap().to_path_buf();

    {
        let mut history = open(&dir);
        history
            .add(blob_item("blob-mode", 1_000, &payload))
            .unwrap();
    }
    assert_eq!(
        std::fs::metadata(&blob).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        std::fs::metadata(&fan_out).unwrap().permissions().mode() & 0o777,
        0o700
    );

    // Loosen permissions to 0644 and 0755 and verify start-up sweep repairs both.
    std::fs::set_permissions(&blob, std::fs::Permissions::from_mode(0o644)).unwrap();
    std::fs::set_permissions(&fan_out, std::fs::Permissions::from_mode(0o755)).unwrap();
    let _history = open(&dir);
    assert_eq!(
        std::fs::metadata(&blob).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        std::fs::metadata(&fan_out).unwrap().permissions().mode() & 0o777,
        0o700
    );

    // Loosen blob permission again and verify duplicate write_blob repairs it to 0600.
    std::fs::set_permissions(&blob, std::fs::Permissions::from_mode(0o644)).unwrap();
    blobs::write_blob(&dir, &hash, &payload).unwrap();
    assert_eq!(
        std::fs::metadata(&blob).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

// A timing report, not a gate: it ran in the default suite and could flake under `bounded.py`'s
// nice and parallelism limits (Phase-2.1 test review). Run with `-- --ignored`.
#[test]
#[ignore = "timing report; run with --ignored"]
fn remove_orphans_mode_check_on_1000_blobs_is_fast() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    let history = open(&dir);
    let conn = history.store().connection();

    conn.execute_batch("BEGIN IMMEDIATE").unwrap();
    for id in 1..=1_000i64 {
        let bytes = format!("blob-seed-{id}").into_bytes();
        let hash = *blake3::hash(&bytes).as_bytes();
        blobs::write_blob(&dir, &hash, &bytes).unwrap();
        if id % 2 == 0 {
            // half the files need the repair, so the timing includes the chmod, not only the stat
            std::fs::set_permissions(
                blobs::blob_path(&dir, &hash),
                std::fs::Permissions::from_mode(0o644),
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO items (id, application, first_copied_at, last_copied_at, number_of_copies, pin, title, title_is_alias)
             VALUES (?1, 'app', ?1, ?1, 1, NULL, 't', 0)",
            [id],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO contents (item_id, mime_type, hash, size, value)
             VALUES (?1, 'application/octet-stream', ?2, 300000, NULL)",
            rusqlite::params![id, hash.as_slice()],
        )
        .unwrap();
    }
    conn.execute_batch("COMMIT").unwrap();

    let start = std::time::Instant::now();
    history.store().remove_orphans().unwrap();
    let elapsed = start.elapsed();
    eprintln!("remove_orphans mode check over 1,000 blobs: {elapsed:?}");
    assert!(
        elapsed.as_millis() < 500,
        "1,000-blob mode check took {elapsed:?}"
    );
}

#[test]
fn clear_all_reports_busy_checkpoint_while_reader_holds_wal_and_done_once_released() {
    const CANARY: &str = "LINUXXY-BUSY-CHECKPOINT-CANARY";
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    let mut history = open(&dir);

    history.add(text_item(CANARY, 1_000)).unwrap();
    assert_eq!(history.checkpoint().unwrap(), Checkpoint::Done);
    assert!(has_bytes(
        &std::fs::read(dir.join("history.sqlite3")).unwrap(),
        CANARY.as_bytes()
    ));

    // Open a secondary reader connection and hold a read snapshot across the WAL.
    let reader = Store::open_in_shared(&dir).unwrap();
    reader.connection().execute_batch("BEGIN DEFERRED").unwrap();
    let count: i64 = reader
        .connection()
        .query_row("SELECT COUNT(*) FROM items", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 1);

    let started = std::time::Instant::now();
    let outcome = history.clear_all().unwrap();
    assert_eq!(
        outcome.checkpoint,
        Checkpoint::Busy,
        "active reader snapshot blocks TRUNCATE checkpoint"
    );
    // the busy checkpoint reports at once instead of waiting out the 5 s busy timeout
    // (Phase-2.1 test review 7); 1 s is far from both 0 and 5 s
    assert!(
        started.elapsed() < std::time::Duration::from_secs(1),
        "clear_all waited {:?} on a busy checkpoint",
        started.elapsed()
    );

    // Release the reader snapshot and retry checkpoint(): now TRUNCATE succeeds and overwrites
    // freed pages and truncates the WAL to 0.
    reader.connection().execute_batch("ROLLBACK").unwrap();
    drop(reader);

    assert_eq!(history.checkpoint().unwrap(), Checkpoint::Done);
    assert_eq!(wal_len(&dir), 0);
    assert!(!has_bytes(
        &std::fs::read(dir.join("history.sqlite3")).unwrap(),
        CANARY.as_bytes()
    ));
    assert!(!has_bytes(
        &std::fs::read(dir.join("history.sqlite3-wal")).unwrap(),
        CANARY.as_bytes()
    ));
}

#[test]
fn disk_full_during_merge_count_trim_and_byte_trim_rolls_back_cleanly() {
    // 1. Merge under disk-full
    {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("linuxxy");
        let mut history = open(&dir);
        let large_text = "m".repeat(20_000);
        let orig = history.add(text_item(&large_text, 1_000)).unwrap();

        let pages: i64 = history
            .store()
            .connection()
            .query_row("PRAGMA page_count", [], |r| r.get(0))
            .unwrap();
        history
            .store()
            .connection()
            .pragma_update(None, "max_page_count", pages)
            .unwrap();

        match history.add(text_item(&large_text, 2_000)) {
            Err(StoreError::Write { source, .. }) => {
                assert_eq!(source.kind(), std::io::ErrorKind::StorageFull);
            }
            other => panic!("expected Write(StorageFull) on merge, got {other:?}"),
        }

        let items = history.store().load_items(true).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].id, orig.id);
        assert_eq!(items[0].number_of_copies, 1);
        assert_eq!(items[0].last_copied_at, 1_000);
        assert_eq!(
            items[0].contents[0].value.as_deref(),
            Some(large_text.as_bytes())
        );

        lift_disk_limit(&history);
        let merged = history.add(text_item(&large_text, 3_000)).unwrap();
        assert!(merged.merged);
    }

    // 2. Count trim under disk-full: the insert fits, the trim's own DELETE fills the disk
    // (Phase-2.1 test review: the old version failed in the insert and never reached the trim).
    {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("linuxxy");
        let mut history = History::open(
            &dir,
            TestClock(FIXED_NOW_MS),
            HistorySettings {
                history_size: 2,
                max_bytes: 1024 * 1_048_576,
                sort_by: SortBy::LastCopiedAt,
                pin_to: PinTo::Top,
            },
        )
        .unwrap();
        history.add(text_item("keep-1", 1_000)).unwrap();
        history.add(text_item("keep-2", 2_000)).unwrap();
        fill_disk_on_delete(&history);

        match history.add(text_item(&"c".repeat(20_000), 3_000)) {
            Err(StoreError::Write { source, .. }) => {
                assert_eq!(source.kind(), std::io::ErrorKind::StorageFull);
            }
            other => panic!("expected Write(StorageFull) on count trim, got {other:?}"),
        }

        let titles: Vec<String> = history
            .summaries()
            .unwrap()
            .into_iter()
            .map(|s| s.title)
            .collect();
        assert_eq!(titles, vec!["keep-2", "keep-1"]);

        lift_disk_limit(&history);
        history.add(text_item("after", 4_000)).unwrap();
        assert_eq!(history.summaries().unwrap().len(), 2);
    }

    // 3. Byte trim under disk-full, same technique.
    {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("linuxxy");
        let mut history = History::open(
            &dir,
            TestClock(FIXED_NOW_MS),
            HistorySettings {
                history_size: 200,
                max_bytes: 25_000,
                sort_by: SortBy::LastCopiedAt,
                pin_to: PinTo::Top,
            },
        )
        .unwrap();
        let first_text = "b".repeat(15_000);
        history.add(text_item(&first_text, 1_000)).unwrap();
        fill_disk_on_delete(&history);

        match history.add(text_item(&"n".repeat(20_000), 2_000)) {
            Err(StoreError::Write { source, .. }) => {
                assert_eq!(source.kind(), std::io::ErrorKind::StorageFull);
            }
            other => panic!("expected Write(StorageFull) on byte trim, got {other:?}"),
        }

        let items = history.store().load_items(true).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(
            items[0].contents[0].value.as_deref(),
            Some(first_text.as_bytes())
        );

        lift_disk_limit(&history);
        history.add(text_item(&"a".repeat(20_000), 3_000)).unwrap();
        let after = history.store().load_items(false).unwrap();
        assert_eq!(after.len(), 1, "the byte trim ran once the disk had room");
    }
}

/// Lets the next insert fit (64 spare pages) but makes any DELETE on `items` write 1 MiB, so a
/// trim inside `add` is what hits SQLITE_FULL (Phase-2.1 test review).
fn fill_disk_on_delete(history: &History) {
    let connection = history.store().connection();
    connection
        .execute_batch(
            "CREATE TABLE pad (x BLOB);
             CREATE TRIGGER pad_on_delete AFTER DELETE ON items
             BEGIN INSERT INTO pad VALUES (zeroblob(1048576)); END;",
        )
        .unwrap();
    let pages: i64 = connection
        .query_row("PRAGMA page_count", [], |r| r.get(0))
        .unwrap();
    connection
        .pragma_update(None, "max_page_count", pages + 64)
        .unwrap();
}

fn lift_disk_limit(history: &History) {
    let connection = history.store().connection();
    connection
        .execute_batch("DROP TRIGGER IF EXISTS pad_on_delete;")
        .unwrap();
    connection
        .pragma_update(None, "max_page_count", 1_073_741_823_i64)
        .unwrap();
}

// Phase-2.1 security review L1: a symlink planted at a blob's name is replaced, never followed —
// its target keeps its bytes and its mode.
#[test]
fn a_symlink_at_a_blob_name_is_replaced_not_followed() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    let _history = open(&dir);
    let victim = temp.path().join("victim.txt");
    std::fs::write(&victim, b"not yours").unwrap();
    std::fs::set_permissions(&victim, std::fs::Permissions::from_mode(0o644)).unwrap();

    let bytes = vec![b'v'; 300_000];
    let hash = *blake3::hash(&bytes).as_bytes();
    let blob = blobs::blob_path(&dir, &hash);
    std::fs::create_dir_all(blob.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&victim, &blob).unwrap();

    blobs::write_blob(&dir, &hash, &bytes).unwrap();

    let meta = std::fs::symlink_metadata(&blob).unwrap();
    assert!(
        meta.file_type().is_file(),
        "the link was replaced by the blob"
    );
    assert_eq!(std::fs::read(&blob).unwrap(), bytes);
    assert_eq!(std::fs::read(&victim).unwrap(), b"not yours");
    assert_eq!(
        std::fs::metadata(&victim).unwrap().permissions().mode() & 0o777,
        0o644
    );
}

// C-010 (TASK-2.3.6): Clear all deletes every set-aside database and blob directory without following symlinks.
/// TASK-3.2.3: the banner's *Delete* removes the set-aside payloads and nothing of the live
/// store; a symlink named like one is removed, never followed.
#[test]
fn delete_set_aside_removes_only_the_set_aside_entries() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("history.sqlite3"), b"corrupt db").unwrap();
    let mut history = open(&dir);
    let path = history.set_aside().unwrap().to_path_buf();
    assert!(path.exists());
    history.add(text_item("kept", 1_000)).unwrap();

    let outside = temp.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    let target = outside.join("keep.txt");
    std::fs::write(&target, b"keep").unwrap();
    let link = dir.join("blobs.corrupt-2024-01-01");
    std::os::unix::fs::symlink(&outside, &link).unwrap();

    let removed = history.delete_set_aside().unwrap();
    assert!(removed >= 1, "no set-aside entry was removed");
    assert!(!path.exists());
    assert!(!link.exists(), "the symlink itself must be removed");
    assert!(target.exists(), "Delete followed the symlink");
    assert!(history.set_aside().is_none());
    assert_eq!(history.store().load_items(false).unwrap().len(), 1);
}

#[test]
fn clear_all_removes_every_set_aside_entry_without_following_symlinks() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    std::fs::create_dir_all(&dir).unwrap();

    // Corrupt store on disk so open(&dir) triggers recovery and records set_aside
    std::fs::write(dir.join("history.sqlite3"), b"corrupt db").unwrap();
    std::fs::create_dir_all(dir.join("blobs/ab")).unwrap();
    std::fs::write(dir.join("blobs/ab/test"), b"data").unwrap();

    let mut history = open(&dir);
    assert!(
        history.set_aside().is_some(),
        "set_aside() must be Some before clear_all on a recovered store"
    );

    // Store with items and pins
    history.add(text_item("alpha", 1_000)).unwrap();
    history.add(pinned_item("beta", "a", 2_000)).unwrap();

    // Outside directory that symlink points to
    let outside_dir = temp.path().join("outside_target");
    std::fs::create_dir_all(&outside_dir).unwrap();
    let outside_file = outside_dir.join("preserved.txt");
    std::fs::write(&outside_file, b"keep me safe").unwrap();

    // Set-aside entries for two dates with and without a .2 counter, and -wal / -shm
    let set_aside_files = [
        "history.sqlite3.corrupt-2023-11-14",
        "history.sqlite3.corrupt-2023-11-14-wal",
        "history.sqlite3.corrupt-2023-11-14-shm",
        "history.sqlite3.corrupt-2023-11-14.2",
        "history.sqlite3.corrupt-2023-11-14.2-wal",
        "history.sqlite3.corrupt-2023-11-14.2-shm",
        "history.sqlite3.corrupt-2023-11-15",
        "history.sqlite3.corrupt-2023-11-15.2",
    ];
    for name in &set_aside_files {
        std::fs::write(dir.join(name), b"corrupt db or sidecar").unwrap();
    }

    // Two blobs.corrupt-* directories holding files
    let blobs_dir_1 = dir.join("blobs.corrupt-2023-11-14");
    std::fs::create_dir_all(&blobs_dir_1).unwrap();
    std::fs::write(blobs_dir_1.join("file1.bin"), b"blob data 1").unwrap();

    let blobs_dir_2 = dir.join("blobs.corrupt-2023-11-15.2");
    std::fs::create_dir_all(&blobs_dir_2).unwrap();
    std::fs::write(blobs_dir_2.join("file2.bin"), b"blob data 2").unwrap();

    // A blobs.corrupt-<date> symlink pointing to outside_dir
    let symlink_path = dir.join("blobs.corrupt-2023-11-16");
    std::os::unix::fs::symlink(&outside_dir, &symlink_path).unwrap();

    // Unrelated entries
    let unrelated = ["history.sqlite3.bak", "notes.txt", "blobs.corrupt-notes"];
    for name in &unrelated {
        std::fs::write(dir.join(name), b"unrelated data").unwrap();
    }

    // Run clear_all
    let outcome = history.clear_all().unwrap();
    assert_eq!(outcome.checkpoint, Checkpoint::Done);

    // Verification:
    // 1. Every set-aside entry is gone
    for name in &set_aside_files {
        assert!(!dir.join(name).exists(), "{name} should have been deleted");
    }
    assert!(
        !blobs_dir_1.exists(),
        "blobs_dir_1 should have been deleted"
    );
    assert!(
        !blobs_dir_2.exists(),
        "blobs_dir_2 should have been deleted"
    );

    // 2. The symlink is gone, but outside target and its files still exist
    assert!(!symlink_path.exists(), "symlink should have been deleted");
    assert!(
        outside_dir.is_dir(),
        "outside directory must not be deleted"
    );
    assert_eq!(std::fs::read(&outside_file).unwrap(), b"keep me safe");

    // 3. Unrelated entries still exist
    for name in &unrelated {
        assert!(dir.join(name).exists(), "{name} must be untouched");
    }

    // 4. set_aside() is None
    assert!(history.set_aside().is_none());

    // 5. Live store reopens empty with pin_order = []
    drop(history);
    let reopened = open(&dir);
    assert_eq!(
        reopened.summaries().unwrap(),
        Vec::<linuxxy_core::store::Summary>::new()
    );
    assert_eq!(reopened.pin_order().unwrap(), Vec::<String>::new());
    assert!(reopened.set_aside().is_none());
}

#[test]
fn clear_leaves_all_set_aside_entries_in_place() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    let mut history = open(&dir);

    history.add(text_item("alpha", 1_000)).unwrap();
    history.add(pinned_item("beta", "a", 2_000)).unwrap();

    let set_aside_name = "history.sqlite3.corrupt-2023-11-14";
    std::fs::write(dir.join(set_aside_name), b"corrupt").unwrap();

    let blobs_corrupt = dir.join("blobs.corrupt-2023-11-14");
    std::fs::create_dir_all(&blobs_corrupt).unwrap();
    std::fs::write(blobs_corrupt.join("test.bin"), b"data").unwrap();

    // Run clear (not clear_all)
    history.clear().unwrap();

    // Set-aside files must still exist
    assert!(dir.join(set_aside_name).is_file());
    assert!(blobs_corrupt.join("test.bin").is_file());

    // Pinned item stays, unpinned item deleted
    let summaries = history.summaries().unwrap();
    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries[0].title, "beta");
}

#[test]
fn matcher_accepts_set_aside_corrupt_names_and_rejects_unrelated() {
    use linuxxy_core::store::is_set_aside_name;

    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    std::fs::create_dir_all(&dir).unwrap();

    // First corruption
    std::fs::write(dir.join("history.sqlite3"), b"junk1").unwrap();
    std::fs::write(dir.join("history.sqlite3-wal"), b"junk1").unwrap();
    std::fs::write(dir.join("history.sqlite3-shm"), b"junk1").unwrap();
    std::fs::create_dir_all(dir.join("blobs/ab")).unwrap();
    std::fs::write(dir.join("blobs/ab/test1"), b"junk1").unwrap();
    let (store1, set_aside1) = Store::open_or_recover(&dir, &TestClock(FIXED_NOW_MS)).unwrap();
    drop(store1);
    assert!(set_aside1.is_some());

    // Second corruption on same date produces .2 names
    std::fs::write(dir.join("history.sqlite3"), b"junk2").unwrap();
    std::fs::write(dir.join("history.sqlite3-wal"), b"junk2").unwrap();
    std::fs::write(dir.join("history.sqlite3-shm"), b"junk2").unwrap();
    std::fs::create_dir_all(dir.join("blobs/cd")).unwrap();
    std::fs::write(dir.join("blobs/cd/test2"), b"junk2").unwrap();
    let (store2, set_aside2) = Store::open_or_recover(&dir, &TestClock(FIXED_NOW_MS)).unwrap();
    let set_aside2 = set_aside2.expect("second corruption should produce set_aside with .2");
    assert!(set_aside2.to_str().unwrap().ends_with(".2"));
    drop(store2);

    // Matcher accepts every real directory entry produced by recovery
    for entry in std::fs::read_dir(&dir).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name().to_str().unwrap().to_string();
        if name != "history.sqlite3" && name != "blobs" && !name.starts_with("history.sqlite3-") {
            assert!(
                is_set_aside_name(&name),
                "real directory entry {name} must match is_set_aside_name"
            );
        }
    }

    // Specific .2 checks
    assert!(is_set_aside_name(&format!(
        "history.sqlite3.corrupt-{FIXED_DATE}.2"
    )));
    assert!(is_set_aside_name(&format!(
        "history.sqlite3.corrupt-{FIXED_DATE}.2-wal"
    )));
    assert!(is_set_aside_name(&format!(
        "history.sqlite3.corrupt-{FIXED_DATE}.2-shm"
    )));
    assert!(is_set_aside_name(&format!("blobs.corrupt-{FIXED_DATE}.2")));

    // And rejects unrelated
    assert!(!is_set_aside_name("history.sqlite3.bak"));
    assert!(!is_set_aside_name("notes.txt"));
    assert!(!is_set_aside_name("blobs.corrupt-notes"));
}
