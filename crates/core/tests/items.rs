//! Item persistence, BLAKE3 hashes and blob files (TASK-1.1.2).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use linuxxy_core::content::{Content, NewItem};
use linuxxy_core::store::{Store, StoreError, blobs};

const INLINE_SIZE: usize = 262_144;
const BLOB_SIZE: usize = 262_145;
const CRASH_DIR_ENV: &str = "LINUXXY_CRASH_TEST_DIR";
const CRASH_TEST: &str =
    "a_kill_between_blob_write_and_commit_leaves_an_orphan_the_next_open_cleans";
const CRASH_PAYLOAD: usize = 300_000;

fn open(dir: &Path) -> Store {
    let dir = dir.join("linuxxy");
    Store::open_in(&dir).unwrap()
}

fn item(contents: Vec<Content>) -> NewItem {
    NewItem {
        application: Some("org.example.App".to_string()),
        first_copied_at: 1_700_000_000_000,
        last_copied_at: 1_700_000_000_500,
        number_of_copies: 1,
        pin: None,
        title: "probe".to_string(),
        title_is_alias: false,
        contents,
    }
}

fn content(mime_type: &str, bytes: Vec<u8>) -> Content {
    Content {
        mime_type: mime_type.to_string(),
        bytes,
    }
}

fn mode(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

/// The path §4.1 prescribes: `blobs/<first 2 hex>/<64 hex>`, built independently of the crate's
/// own helper.
fn blob_file(data_dir: &Path, bytes: &[u8]) -> PathBuf {
    let hex = blake3::hash(bytes).to_hex().to_string();
    data_dir.join("linuxxy/blobs").join(&hex[..2]).join(&hex)
}

fn load_values_of(store: &Store, mime_type: &str) -> Option<Vec<u8>> {
    store
        .load_items(true)
        .unwrap()
        .into_iter()
        .flat_map(|item| item.contents)
        .find(|content| content.mime_type == mime_type)
        .and_then(|content| content.value)
}

#[test]
fn an_item_with_three_contents_round_trips() {
    let temp = tempfile::tempdir().unwrap();
    let store = open(temp.path());

    let payloads = [
        ("text/plain;charset=utf-8", b"hello".to_vec()),
        ("text/html", b"<b>hello</b>".to_vec()),
        (
            "image/png",
            vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A],
        ),
    ];
    let mut item = item(
        payloads
            .iter()
            .map(|(mime_type, bytes)| content(mime_type, bytes.clone()))
            .collect(),
    );
    item.pin = Some("b".to_string());
    item.title = "Alias".to_string();
    item.title_is_alias = true;
    item.number_of_copies = 3;
    let id = store.insert_item(&item).unwrap();

    let items = store.load_items(true).unwrap();
    assert_eq!(items.len(), 1);
    let stored = &items[0];
    assert_eq!(stored.id, id);
    assert_eq!(stored.application, item.application);
    assert_eq!(stored.first_copied_at, item.first_copied_at);
    assert_eq!(stored.last_copied_at, item.last_copied_at);
    assert_eq!(stored.number_of_copies, 3);
    assert_eq!(stored.pin.as_deref(), Some("b"));
    assert_eq!(stored.title, "Alias");
    assert!(stored.title_is_alias);
    assert_eq!(stored.contents.len(), 3);
    for ((mime_type, bytes), stored_content) in payloads.iter().zip(&stored.contents) {
        assert_eq!(stored_content.mime_type.as_str(), *mime_type);
        assert_eq!(stored_content.size, bytes.len() as i64);
        assert_eq!(&stored_content.hash, blake3::hash(bytes).as_bytes());
        assert_eq!(stored_content.value.as_deref(), Some(bytes.as_slice()));
    }

    // Without values the same metadata comes back and every value stays None.
    let metadata = store.load_items(false).unwrap();
    assert_eq!(metadata.len(), 1);
    assert_eq!(metadata[0].contents.len(), 3);
    for (metadata_content, stored_content) in metadata[0].contents.iter().zip(&stored.contents) {
        assert_eq!(metadata_content.mime_type, stored_content.mime_type);
        assert_eq!(metadata_content.hash, stored_content.hash);
        assert_eq!(metadata_content.size, stored_content.size);
        assert!(metadata_content.value.is_none());
    }
    assert_eq!(metadata[0].title, "Alias");
}

#[test]
fn payloads_over_the_inline_threshold_become_blob_files() {
    let temp = tempfile::tempdir().unwrap();
    let store = open(temp.path());

    let inline = vec![0x11; INLINE_SIZE];
    let blob = vec![0x22; BLOB_SIZE];
    store
        .insert_item(&item(vec![content("application/x-inline", inline.clone())]))
        .unwrap();
    store
        .insert_item(&item(vec![content("application/x-blob", blob.clone())]))
        .unwrap();

    let inline_value: Option<Vec<u8>> = store
        .connection()
        .query_row(
            "SELECT value FROM contents WHERE mime_type = 'application/x-inline'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(inline_value.as_deref(), Some(inline.as_slice()));
    assert!(!blob_file(temp.path(), &inline).exists());

    let blob_value: Option<Vec<u8>> = store
        .connection()
        .query_row(
            "SELECT value FROM contents WHERE mime_type = 'application/x-blob'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(blob_value.is_none());
    let file = blob_file(temp.path(), &blob);
    assert!(file.is_file(), "expected a blob at {}", file.display());
    assert_eq!(std::fs::read(&file).unwrap(), blob);
    assert_eq!(load_values_of(&store, "application/x-blob"), Some(blob));
}

#[test]
fn blob_files_and_directories_have_strict_permissions() {
    let temp = tempfile::tempdir().unwrap();
    let store = open(temp.path());

    let payload = vec![0x33; BLOB_SIZE];
    store
        .insert_item(&item(vec![content("application/x-blob", payload.clone())]))
        .unwrap();

    let file = blob_file(temp.path(), &payload);
    assert_eq!(mode(&temp.path().join("linuxxy/blobs")), 0o700);
    assert_eq!(mode(file.parent().unwrap()), 0o700);
    assert_eq!(mode(&file), 0o600);
}

#[test]
fn identical_payloads_share_one_blob_file() {
    let temp = tempfile::tempdir().unwrap();
    let store = open(temp.path());

    let payload = vec![0x44; BLOB_SIZE];
    store
        .insert_item(&item(vec![content("application/x-one", payload.clone())]))
        .unwrap();
    store
        .insert_item(&item(vec![content("application/x-two", payload.clone())]))
        .unwrap();

    let fan_out = blob_file(temp.path(), &payload)
        .parent()
        .unwrap()
        .to_path_buf();
    let files: Vec<String> = std::fs::read_dir(&fan_out)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        files.len(),
        1,
        "identical payloads share one file: {files:?}"
    );
}

#[test]
fn orphan_and_temp_files_are_swept_while_referenced_blobs_survive() {
    let temp = tempfile::tempdir().unwrap();
    let store = open(temp.path());

    let referenced = vec![0x55; BLOB_SIZE];
    store
        .insert_item(&item(vec![content(
            "application/x-referenced",
            referenced.clone(),
        )]))
        .unwrap();
    let referenced_file = blob_file(temp.path(), &referenced);

    let orphan = vec![0x66; BLOB_SIZE];
    let orphan_hash = *blake3::hash(&orphan).as_bytes();
    blobs::write_blob(&temp.path().join("linuxxy"), &orphan_hash, &orphan).unwrap();
    let orphan_file = blob_file(temp.path(), &orphan);

    let temp_file = orphan_file.parent().unwrap().join("deadbeef.tmp-999-1");
    std::fs::write(&temp_file, b"leftover").unwrap();

    store.remove_orphans().unwrap();

    assert!(referenced_file.is_file(), "a referenced blob survives");
    assert!(!orphan_file.exists(), "an unreferenced blob is removed");
    assert!(!temp_file.exists(), "a leftover temp file is removed");
}

#[test]
fn a_missing_blob_file_is_an_io_error_naming_the_path() {
    let temp = tempfile::tempdir().unwrap();
    let store = open(temp.path());

    let payload = vec![0x77; BLOB_SIZE];
    let id = store
        .insert_item(&item(vec![content("application/x-lost", payload.clone())]))
        .unwrap();
    let file = blob_file(temp.path(), &payload);
    std::fs::remove_file(&file).unwrap();

    match store.load_items(true) {
        Err(StoreError::Io { path, .. }) => assert_eq!(path, file),
        other => panic!(
            "loading with values expected Io for {}, got {other:?}",
            file.display()
        ),
    }
    match store.read_content(id, "application/x-lost") {
        Err(StoreError::Io { path, .. }) => assert_eq!(path, file),
        other => panic!(
            "read_content expected Io for {}, got {other:?}",
            file.display()
        ),
    }

    // Metadata alone still loads: only reading the bytes needs the file.
    assert_eq!(store.load_items(false).unwrap().len(), 1);
    assert_eq!(store.load_items(false).unwrap()[0].contents.len(), 1);
}

#[test]
fn a_kill_between_blob_write_and_commit_leaves_an_orphan_the_next_open_cleans() {
    if let Some(dir) = std::env::var_os(CRASH_DIR_ENV) {
        crash_child(Path::new(&dir));
        return;
    }

    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", CRASH_TEST, "--nocapture"])
        .env(CRASH_DIR_ENV, &dir)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let ready = lines
        .find(|line| matches!(line, Ok(text) if text == "READY"))
        .expect("the child prints READY on stdout")
        .unwrap();
    assert_eq!(ready, "READY");
    child.kill().unwrap();
    child.wait().unwrap();

    let payload = vec![0xAB; CRASH_PAYLOAD];
    let blob = blob_file(temp.path(), &payload);
    assert!(
        blob.is_file(),
        "the child wrote the blob before the kill: {}",
        blob.display()
    );

    let store = Store::open_in(&dir).unwrap();
    let count: i64 = store
        .connection()
        .query_row("SELECT COUNT(*) FROM items", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 0, "the uncommitted insert must not survive the kill");
    assert!(!blob.exists(), "the next open removes the orphan");
    let integrity: String = store
        .connection()
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .unwrap();
    assert_eq!(integrity, "ok");
}

/// The child half of the crash test: blob written, transaction open, row uncommitted. The parent
/// SIGKILLs this process (TASK-1.1.2).
fn crash_child(dir: &Path) {
    let store = Store::open_in(dir).unwrap();
    let payload = vec![0xAB; CRASH_PAYLOAD];
    let hash = *blake3::hash(&payload).as_bytes();
    blobs::write_blob(dir, &hash, &payload).unwrap();
    store.connection().execute_batch("BEGIN IMMEDIATE").unwrap();
    store
        .connection()
        .execute(
            "INSERT INTO items (first_copied_at, last_copied_at, title) VALUES (1, 1, 'crash')",
            [],
        )
        .unwrap();
    println!("READY");
    std::io::stdout().flush().unwrap();
    // Exits on its own if the parent dies before killing it.
    std::thread::sleep(Duration::from_secs(60));
}

#[test]
fn load_item_matches_load_items_and_handles_unknown_id() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    let store = Store::open_in(&dir).unwrap();

    let inline_payload = b"hello inline".to_vec();
    let blob_payload = vec![0x42; BLOB_SIZE];
    let id = store
        .insert_item(&item(vec![
            content("text/plain", inline_payload.clone()),
            content("application/octet-stream", blob_payload.clone()),
        ]))
        .unwrap();

    assert!(store.load_item(999_999, false).unwrap().is_none());
    assert!(store.load_item(999_999, true).unwrap().is_none());

    let item_no_values = store.load_item(id, false).unwrap().expect("item exists");
    for c in &item_no_values.contents {
        assert!(c.value.is_none());
    }
    let all_no_values = store.load_items(false).unwrap();
    assert_eq!(all_no_values.len(), 1);
    assert_eq!(item_no_values, all_no_values[0]);

    let item_with_values = store.load_item(id, true).unwrap().expect("item exists");
    assert_eq!(
        item_with_values.contents[0].value.as_deref(),
        Some(inline_payload.as_slice())
    );
    assert_eq!(
        item_with_values.contents[1].value.as_deref(),
        Some(blob_payload.as_slice())
    );
    let all_with_values = store.load_items(true).unwrap();
    assert_eq!(all_with_values.len(), 1);
    assert_eq!(item_with_values, all_with_values[0]);

    // Test load_item with two items, loading the second (TASK-2.3.1-R1 criterion 5)
    let second_payload = b"second item payload".to_vec();
    let id2 = store
        .insert_item(&item(vec![content("text/plain", second_payload.clone())]))
        .unwrap();

    let all_two_no_values = store.load_items(false).unwrap();
    assert_eq!(all_two_no_values.len(), 2);
    let item2_no_values = store.load_item(id2, false).unwrap().expect("item2 exists");
    let expected2_no_values = all_two_no_values.into_iter().find(|i| i.id == id2).unwrap();
    assert_eq!(item2_no_values, expected2_no_values);

    let all_two_with_values = store.load_items(true).unwrap();
    assert_eq!(all_two_with_values.len(), 2);
    let item2_with_values = store.load_item(id2, true).unwrap().expect("item2 exists");
    let expected2_with_values = all_two_with_values
        .into_iter()
        .find(|i| i.id == id2)
        .unwrap();
    assert_eq!(item2_with_values, expected2_with_values);
    assert_eq!(
        item2_with_values.contents[0].value.as_deref(),
        Some(second_payload.as_slice())
    );
}
