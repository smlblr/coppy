//! Store integration tests: permissions, WAL, schema v1 and the migration guard (TASK-0.1.3).
#![allow(clippy::unwrap_used)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use rusqlite::Connection;

use linuxxy_core::store::{Store, StoreError};

fn mode(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

fn db_path(dir: &Path) -> PathBuf {
    dir.join("history.sqlite3")
}

fn schema_objects(connection: &Connection) -> Vec<String> {
    let mut stmt = connection
        .prepare("SELECT name FROM sqlite_master WHERE name NOT LIKE 'sqlite_%' ORDER BY name")
        .unwrap();
    let rows = stmt.query_map([], |row| row.get::<_, String>(0)).unwrap();
    rows.map(|row| row.unwrap()).collect()
}

#[test]
fn directory_and_database_have_strict_permissions() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");

    Store::open_in(&dir).unwrap();

    assert_eq!(mode(&dir), 0o700);
    assert_eq!(mode(&db_path(&dir)), 0o600);
}

#[test]
fn wal_file_inherits_the_database_file_mode() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    let store = Store::open_in(&dir).unwrap();

    store
        .connection()
        .execute_batch("BEGIN IMMEDIATE; PRAGMA user_version = 1; COMMIT;")
        .unwrap();

    let wal = dir.join("history.sqlite3-wal");
    assert!(wal.is_file(), "the write-ahead log should exist");
    assert_eq!(mode(&wal), 0o600);
    assert_eq!(mode(&dir.join("history.sqlite3-shm")), 0o600);
}

#[test]
fn journal_mode_is_wal_and_foreign_keys_are_on() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::open_in(&temp.path().join("linuxxy")).unwrap();

    let journal: String = store
        .connection()
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .unwrap();
    assert_eq!(journal.to_lowercase(), "wal");

    let foreign_keys: i64 = store
        .connection()
        .query_row("PRAGMA foreign_keys", [], |row| row.get(0))
        .unwrap();
    assert_eq!(foreign_keys, 1);
}

#[test]
fn secure_delete_is_on() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::open_in(&temp.path().join("linuxxy")).unwrap();

    let secure_delete: i64 = store
        .connection()
        .query_row("PRAGMA secure_delete", [], |row| row.get(0))
        .unwrap();
    assert_eq!(secure_delete, 1);
}

#[test]
fn user_version_is_the_current_schema() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::open_in(&temp.path().join("linuxxy")).unwrap();

    let version: i64 = store
        .connection()
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(version, 2);
}

#[test]
fn schema_v1_creates_the_expected_objects() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::open_in(&temp.path().join("linuxxy")).unwrap();

    let objects = schema_objects(store.connection());
    for expected in [
        "items",
        "contents",
        "meta",
        "items_last",
        "items_first",
        "items_count",
        "items_pin",
        "contents_hash",
    ] {
        assert!(
            objects.iter().any(|name| name == expected),
            "missing {expected} in {objects:?}"
        );
    }

    // M0 carry-over (TASK-1.1.2): a name check passes with a wrong column list, so each index
    // statement is compared with §4.2 verbatim — SQLite stores the text as written, padding
    // included.
    let mut statement = store
        .connection()
        .prepare(
            "SELECT name, sql FROM sqlite_master WHERE type = 'index' AND name NOT LIKE 'sqlite_%' ORDER BY name",
        )
        .unwrap();
    let indexes: Vec<(String, String)> = statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .map(|row| row.unwrap())
        .collect();
    assert_eq!(
        indexes,
        vec![
            (
                "contents_hash".to_string(),
                "CREATE INDEX contents_hash ON contents(mime_type, hash)".to_string()
            ),
            (
                "items_count".to_string(),
                "CREATE INDEX items_count ON items(number_of_copies DESC)".to_string()
            ),
            (
                "items_first".to_string(),
                "CREATE INDEX items_first ON items(first_copied_at DESC)".to_string()
            ),
            (
                "items_last".to_string(),
                "CREATE INDEX items_last  ON items(last_copied_at DESC)".to_string()
            ),
            (
                "items_pin".to_string(),
                "CREATE INDEX items_pin   ON items(pin) WHERE pin IS NOT NULL".to_string()
            ),
        ]
    );
}

#[test]
fn reopening_is_a_no_op() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");

    let first_objects = {
        let store = Store::open_in(&dir).unwrap();
        store
            .connection()
            .execute("INSERT INTO meta (key, value) VALUES ('probe', 'kept')", [])
            .unwrap();
        schema_objects(store.connection())
    };

    let store = Store::open_in(&dir).unwrap();
    let version: i64 = store
        .connection()
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();

    assert_eq!(version, 2);
    assert_eq!(schema_objects(store.connection()), first_objects);
    let kept: String = store
        .connection()
        .query_row("SELECT value FROM meta WHERE key = 'probe'", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(kept, "kept");
}

#[test]
fn refuses_a_newer_schema_without_downgrading() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    std::fs::create_dir_all(&dir).unwrap();
    let path = db_path(&dir);
    Connection::open(&path)
        .unwrap()
        .pragma_update(None, "user_version", 99)
        .unwrap();

    match Store::open_in(&dir) {
        Err(StoreError::NewerSchema { found, supported }) => {
            assert_eq!((found, supported), (99, 2));
        }
        Err(other) => panic!("expected NewerSchema, got {other:?}"),
        Ok(_) => panic!("expected NewerSchema, opening succeeded"),
    }

    let untouched = Connection::open(&path).unwrap();
    let version: i64 = untouched
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(version, 99);
    let journal: String = untouched
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .unwrap();
    assert_eq!(journal.to_lowercase(), "delete");
}

#[test]
fn refuses_a_negative_schema_version() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    std::fs::create_dir_all(&dir).unwrap();
    Connection::open(db_path(&dir))
        .unwrap()
        .pragma_update(None, "user_version", -1)
        .unwrap();

    assert!(matches!(
        Store::open_in(&dir),
        Err(StoreError::InvalidSchema(-1))
    ));
}

#[test]
fn tightens_a_preexisting_database_and_its_sidecars() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    std::fs::create_dir_all(&dir).unwrap();
    let path = db_path(&dir);
    for file in [
        path.clone(),
        dir.join("history.sqlite3-wal"),
        dir.join("history.sqlite3-shm"),
    ] {
        std::fs::write(&file, b"").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    }

    // Held open: closing the last connection deletes the -wal and -shm files.
    let _store = Store::open_in(&dir).unwrap();

    assert_eq!(mode(&path), 0o600);
    assert_eq!(mode(&dir.join("history.sqlite3-wal")), 0o600);
    assert_eq!(mode(&dir.join("history.sqlite3-shm")), 0o600);
}

#[test]
fn tightens_a_preexisting_directory() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();

    Store::open_in(&dir).unwrap();

    assert_eq!(mode(&dir), 0o700);
}

#[test]
fn shared_open_does_not_sweep_uncommitted_blobs_while_open_in_does() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");

    let _store = Store::open_in(&dir).unwrap();

    let bytes = vec![0x42; linuxxy_core::store::blobs::INLINE_MAX + 1];
    let hash = *blake3::hash(&bytes).as_bytes();
    linuxxy_core::store::blobs::write_blob(&dir, &hash, &bytes).unwrap();
    let blob = linuxxy_core::store::blobs::blob_path(&dir, &hash);
    assert!(blob.is_file(), "blob should be written to disk");

    let _shared = Store::open_in_shared(&dir).unwrap();
    assert!(
        blob.is_file(),
        "uncommitted blob must survive Store::open_in_shared"
    );

    let _sweeping = Store::open_in(&dir).unwrap();
    assert!(
        !blob.exists(),
        "uncommitted blob must be swept by Store::open_in"
    );
}

const XDG_CHILD_ENV: &str = "LINUXXY_XDG_DATA_HOME_CHILD";

/// In-process environment mutation is unsafe in edition 2024 and forbidden workspace-wide, so the
/// child re-exec sets `XDG_DATA_HOME` for itself and the parent checks where the file landed
/// (TASK-0.1.3). Both cases share this one test function.
#[test]
fn xdg_data_home_is_honoured_and_relative_is_ignored() {
    if std::env::var_os(XDG_CHILD_ENV).is_some() {
        match Store::open_default() {
            Ok(_) => return,
            Err(StoreError::NoDataDir) => std::process::exit(3),
            Err(other) => panic!("{other:?}"),
        }
    }

    let exe = std::env::current_exe().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let run = |xdg: &std::ffi::OsStr, home: &std::ffi::OsStr| {
        std::process::Command::new(&exe)
            .args([
                "--exact",
                "xdg_data_home_is_honoured_and_relative_is_ignored",
            ])
            .env(XDG_CHILD_ENV, "1")
            .env("XDG_DATA_HOME", xdg)
            .env("HOME", home)
            .current_dir(temp.path())
            .status()
            .unwrap()
    };

    let absolute = temp.path().join("data");
    std::fs::create_dir_all(&absolute).unwrap();
    assert!(run(absolute.as_os_str(), temp.path().as_os_str()).success());
    assert!(absolute.join("linuxxy/history.sqlite3").is_file());

    let home = temp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    assert!(run(std::ffi::OsStr::new("relative/path"), home.as_os_str()).success());
    assert!(home.join(".local/share/linuxxy/history.sqlite3").is_file());

    // A relative HOME must not fall back to the working directory.
    let status = run(
        std::ffi::OsStr::new(""),
        std::ffi::OsStr::new("relative-home"),
    );
    assert_eq!(status.code(), Some(3));
    assert!(!temp.path().join("relative-home").exists());
    assert!(!temp.path().join(".local").exists());
}
