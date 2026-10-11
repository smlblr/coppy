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
fn user_version_is_one() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::open_in(&temp.path().join("linuxxy")).unwrap();

    let version: i64 = store
        .connection()
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(version, 1);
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
}

#[test]
fn reopening_is_a_no_op() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");

    let first_objects = {
        let store = Store::open_in(&dir).unwrap();
        schema_objects(store.connection())
    };

    let store = Store::open_in(&dir).unwrap();
    let version: i64 = store
        .connection()
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();

    assert_eq!(version, 1);
    assert_eq!(schema_objects(store.connection()), first_objects);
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
            assert_eq!((found, supported), (99, 1));
        }
        Err(other) => panic!("expected NewerSchema, got {other:?}"),
        Ok(_) => panic!("expected NewerSchema, opening succeeded"),
    }

    let version: i64 = Connection::open(&path)
        .unwrap()
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(version, 99);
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

const XDG_CHILD_ENV: &str = "LINUXXY_XDG_DATA_HOME_CHILD";

/// In-process environment mutation is unsafe in edition 2024 and forbidden workspace-wide, so the
/// child re-exec sets `XDG_DATA_HOME` for itself and the parent checks where the file landed
/// (TASK-0.1.3). Both cases share this one test function.
#[test]
fn xdg_data_home_is_honoured_and_relative_is_ignored() {
    if std::env::var_os(XDG_CHILD_ENV).is_some() {
        Store::open_default().unwrap();
        return;
    }

    let exe = std::env::current_exe().unwrap();
    let run = |xdg: &std::ffi::OsStr, home: &Path| {
        std::process::Command::new(&exe)
            .args([
                "--exact",
                "xdg_data_home_is_honoured_and_relative_is_ignored",
            ])
            .env(XDG_CHILD_ENV, "1")
            .env("XDG_DATA_HOME", xdg)
            .env("HOME", home)
            .status()
            .unwrap()
    };

    let temp = tempfile::tempdir().unwrap();

    let absolute = temp.path().join("data");
    std::fs::create_dir_all(&absolute).unwrap();
    assert!(run(absolute.as_os_str(), temp.path()).success());
    assert!(absolute.join("linuxxy/history.sqlite3").is_file());

    let home = temp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    assert!(run(std::ffi::OsStr::new("relative/path"), &home).success());
    assert!(home.join(".local/share/linuxxy/history.sqlite3").is_file());
}
