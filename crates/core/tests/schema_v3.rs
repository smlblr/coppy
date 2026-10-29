//! TASK-2.1.3-R1: `schema_v3.sql` widens the pin check to Maccy 2.8.0's symbols by rebuilding
//! `items`; a populated v2 store keeps every row, content, index and blob reference.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use coppy_core::clock::SystemClock;
use coppy_core::content::{Content, NewItem};
use coppy_core::order::{PinTo, SortBy};
use coppy_core::store::{Edit, History, HistorySettings};
use rusqlite::Connection;

fn settings() -> HistorySettings {
    HistorySettings {
        history_size: 200,
        max_bytes: 1024 * 1_048_576,
        sort_by: SortBy::LastCopiedAt,
        pin_to: PinTo::Top,
    }
}

fn item(title: &str, mime_type: &str, bytes: Vec<u8>) -> NewItem {
    NewItem {
        application: Some("org.gnome.TextEditor".to_string()),
        first_copied_at: 1,
        last_copied_at: 1,
        number_of_copies: 1,
        pin: None,
        title: title.to_string(),
        title_is_alias: false,
        contents: vec![Content {
            mime_type: mime_type.to_string(),
            bytes,
        }],
    }
}

/// Rebuilds `items` with v1/v2's letter-only pin check and marks the store v2, as a v2 build left it.
const BACK_TO_V2: &str = "
BEGIN;
CREATE TABLE items_v2 (
  id               INTEGER PRIMARY KEY,
  application      TEXT,
  first_copied_at  INTEGER NOT NULL,
  last_copied_at   INTEGER NOT NULL,
  number_of_copies INTEGER NOT NULL DEFAULT 1 CHECK (number_of_copies >= 1),
  pin              TEXT CHECK (pin IS NULL OR pin = '' OR (length(pin) = 1 AND pin GLOB '[a-z]')),
  title            TEXT NOT NULL DEFAULT '',
  title_is_alias   INTEGER NOT NULL DEFAULT 0 CHECK (title_is_alias IN (0, 1)),
  ocr_state        INTEGER NOT NULL DEFAULT 0 CHECK (ocr_state IN (0, 1, 2))
);
INSERT INTO items_v2 SELECT id, application, first_copied_at, last_copied_at, number_of_copies,
  pin, title, title_is_alias, ocr_state FROM items;
DROP TABLE items;
ALTER TABLE items_v2 RENAME TO items;
CREATE INDEX items_last  ON items(last_copied_at DESC);
CREATE INDEX items_first ON items(first_copied_at DESC);
CREATE INDEX items_count ON items(number_of_copies DESC);
CREATE INDEX items_pin   ON items(pin) WHERE pin IS NOT NULL;
PRAGMA user_version = 2;
COMMIT;
";

fn rows(connection: &Connection, sql: &str) -> Vec<String> {
    let mut statement = connection.prepare(sql).unwrap();
    let count = statement.column_count();
    statement
        .query_map([], |row| {
            Ok((0..count)
                .map(|i| format!("{:?}", row.get_ref(i).unwrap()))
                .collect::<Vec<_>>()
                .join("|"))
        })
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

#[test]
fn a_populated_v2_store_migrates_to_v3_and_takes_symbol_pins() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("coppy");
    let (items_before, contents_before, indexes_before) = {
        let mut history = History::open(&dir, SystemClock, settings()).unwrap();
        history
            .add(item("text", "text/plain;charset=utf-8", b"text".to_vec()))
            .unwrap();
        // Over the 256 KiB inline limit: the value lives in a blob file, referenced by hash.
        history
            .add(item("big", "text/plain;charset=utf-8", vec![b'x'; 300_000]))
            .unwrap();
        let pinned = history
            .add(item(
                "pinned",
                "text/plain;charset=utf-8",
                b"pinned".to_vec(),
            ))
            .unwrap();
        history
            // A letter, not a random key: BACK_TO_V2 copies the row under the letter-only check.
            .pin(pinned.id, &mut |_| 0)
            .unwrap();
        let aliased = history
            .add(item(
                "aliased",
                "text/plain;charset=utf-8",
                b"aliased".to_vec(),
            ))
            .unwrap();
        history
            .edit(
                aliased.id,
                Edit {
                    alias: Some("mine".to_string()),
                    ..Default::default()
                },
                false,
                "Image",
            )
            .unwrap();
        let image = history
            .add(item("Image", "image/png", b"png".to_vec()))
            .unwrap();
        history
            .set_ocr_title(image.id, Some("words".to_string()))
            .unwrap();
        let connection = history.store().connection();
        connection
            .execute_batch("PRAGMA foreign_keys = OFF;")
            .unwrap();
        connection.execute_batch(BACK_TO_V2).unwrap();
        connection
            .execute_batch("PRAGMA foreign_keys = ON;")
            .unwrap();
        (
            rows(connection, "SELECT * FROM items ORDER BY id"),
            rows(
                connection,
                "SELECT id, item_id, mime_type, hash, size, value IS NULL FROM contents ORDER BY id",
            ),
            rows(
                connection,
                "SELECT name FROM sqlite_schema WHERE type = 'index' AND tbl_name = 'items' ORDER BY name",
            ),
        )
    };
    assert_eq!(contents_before.len(), 5);

    let history = History::open(&dir, SystemClock, settings()).unwrap();
    let connection = history.store().connection();
    assert_eq!(rows(connection, "PRAGMA user_version"), vec!["Integer(3)"]);
    assert_eq!(
        rows(connection, "SELECT * FROM items ORDER BY id"),
        items_before
    );
    assert_eq!(
        rows(
            connection,
            "SELECT id, item_id, mime_type, hash, size, value IS NULL FROM contents ORDER BY id"
        ),
        contents_before,
        "dropping the old items table must not cascade into contents"
    );
    assert_eq!(
        rows(
            connection,
            "SELECT name FROM sqlite_schema WHERE type = 'index' AND tbl_name = 'items' ORDER BY name"
        ),
        indexes_before
    );
    assert_eq!(
        rows(connection, "PRAGMA integrity_check"),
        vec![format!("{:?}", rusqlite::types::ValueRef::Text(b"ok"))]
    );
    assert!(rows(connection, "PRAGMA foreign_key_check").is_empty());
    assert_eq!(rows(connection, "PRAGMA foreign_keys"), vec!["Integer(1)"]);
    assert!(
        history
            .store()
            .read_content_by_hash(
                &{
                    let hash: Vec<u8> = connection
                        .query_row("SELECT hash FROM contents WHERE size = 300000", [], |r| {
                            r.get(0)
                        })
                        .unwrap();
                    hash.try_into().unwrap()
                },
                "text/plain;charset=utf-8"
            )
            .unwrap()
            .len()
            == 300_000,
        "the blob is still read by its hash"
    );

    for key in ["[", "]", ";", "'", ".", "/", "-", "=", "\\"] {
        connection
            .execute("UPDATE items SET pin = ?1 WHERE title = 'text'", [key])
            .unwrap_or_else(|e| panic!("pin {key:?} refused: {e}"));
    }
    for refused in ["#", "ab", ",", "`", "A"] {
        assert!(
            connection
                .execute("UPDATE items SET pin = ?1 WHERE title = 'text'", [refused])
                .is_err(),
            "pin {refused:?} accepted"
        );
    }
    drop(history);

    // An already-v3 store opens unchanged.
    let history = History::open(&dir, SystemClock, settings()).unwrap();
    assert_eq!(
        rows(history.store().connection(), "PRAGMA user_version"),
        vec!["Integer(3)"]
    );
}
