//! Item and content rows: insert, load and read back (TASK-1.1.2); the transaction-scoped
//! helpers `History::add` composes (TASK-1.1.3).

use std::path::Path;

use rusqlite::{Connection, Row, Transaction, TransactionBehavior, params};

use super::{DB_FILENAME, Store, StoreError, blobs};
use crate::content::{Content, NewItem};
use crate::order::OrderKey;

/// A stored item row with its contents, as `Store::load_items` returns it (§4.2).
#[derive(Clone, PartialEq, Eq)]
pub struct StoredItem {
    pub id: i64,
    pub application: Option<String>,
    pub first_copied_at: i64,
    pub last_copied_at: i64,
    pub number_of_copies: i64,
    pub pin: Option<String>,
    pub title: String,
    pub title_is_alias: bool,
    pub contents: Vec<StoredContent>,
}

/// A stored content row; `value` carries the bytes only when the caller asked for them.
#[derive(Clone, PartialEq, Eq)]
pub struct StoredContent {
    pub mime_type: String,
    pub hash: [u8; 32],
    pub size: i64,
    pub value: Option<Vec<u8>>,
}

/// §16.5: no log or panic message may carry clipboard contents — `Debug` prints the metadata and
/// a redacted title, never bytes, values or hashes (a hash of a short secret is guessable);
/// Phase-1.1 review carry-over, TASK-1.2.3.
impl std::fmt::Debug for StoredItem {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("StoredItem")
            .field("id", &self.id)
            .field("application", &self.application)
            .field("first_copied_at", &self.first_copied_at)
            .field("last_copied_at", &self.last_copied_at)
            .field("number_of_copies", &self.number_of_copies)
            .field("pin", &self.pin)
            .field("title", &crate::content::redacted_title(&self.title))
            .field("title_is_alias", &self.title_is_alias)
            .field("contents", &self.contents)
            .finish()
    }
}

impl std::fmt::Debug for StoredContent {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("StoredContent")
            .field("mime_type", &self.mime_type)
            .field("size", &self.size)
            .finish()
    }
}

/// Where one content's bytes live (TASK-3.1.2): inline in the database (≤ 256 KiB) or a blob
/// file streamed from disk — never both in memory at once (D20).
#[derive(Debug)]
pub enum ContentLocation {
    Inline(Vec<u8>),
    Blob(std::path::PathBuf),
}

impl Store {
    /// §5.3-A's queue: waiting, non-aliased images in insertion order, with the PNG hash — ids
    /// move on every merge, so the worker reads and writes by what the row is (TASK-3.1.4).
    pub fn ocr_queue(&self, limit: usize) -> Result<Vec<(i64, [u8; 32])>, StoreError> {
        let mut statement = self.connection.prepare(
            "SELECT i.id, c.hash FROM items i
             JOIN contents c ON c.item_id = i.id
             WHERE i.ocr_state = 0 AND i.title_is_alias = 0 AND c.mime_type = 'image/png'
             ORDER BY i.id ASC LIMIT ?1",
        )?;
        let rows = statement.query_map([limit as i64], |row| Ok((row.get(0)?, row.get(1)?)))?;
        let mut queue = Vec::new();
        for row in rows {
            let (id, hash): (i64, Vec<u8>) = row?;
            let hash: [u8; 32] = hash.try_into().map_err(|_| StoreError::Io {
                path: self.dir.join("history.sqlite3"),
                source: std::io::Error::new(std::io::ErrorKind::InvalidData, "bad content hash"),
            })?;
            queue.push((id, hash));
        }
        Ok(queue)
    }

    /// One content's location by item id and MIME name (`UNIQUE(item_id, mime_type)`): reads the
    /// inline value or names the blob file. A blob is **not** read here — `load_item(.., true)`
    /// would pull it into memory, which `ReadContent`'s RSS bound forbids.
    pub fn content_location(
        &self,
        id: i64,
        mime_type: &str,
    ) -> Result<Option<ContentLocation>, StoreError> {
        let mut statement = self
            .connection
            .prepare("SELECT value, hash FROM contents WHERE item_id = ?1 AND mime_type = ?2")?;
        let mut rows = statement.query(rusqlite::params![id, mime_type])?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        let inline: Option<Vec<u8>> = row.get(0)?;
        let hash: Vec<u8> = row.get(1)?;
        let hash: [u8; 32] = hash.try_into().map_err(|_| StoreError::Io {
            path: self.dir.join("history.sqlite3"),
            source: std::io::Error::new(std::io::ErrorKind::InvalidData, "bad content hash"),
        })?;
        Ok(Some(match inline {
            Some(value) => ContentLocation::Inline(value),
            None => ContentLocation::Blob(blobs::blob_path(&self.dir, &hash)),
        }))
    }
}

impl Store {
    /// Hashes every content and, when it is over the inline threshold, writes its blob **before**
    /// the transaction — a crash leaves an orphan file, never a row pointing at nothing — then
    /// inserts the item and its contents in one `IMMEDIATE` transaction (TASK-1.1.2).
    pub fn insert_item(&self, item: &NewItem) -> Result<i64, StoreError> {
        let db_path = self.dir.join(DB_FILENAME);
        let prepared = prepare_contents(self, &item.contents)?;
        let transaction = begin_immediate(&self.connection, &db_path)?;
        let id = insert_item_rows(&transaction, item, &prepared, &db_path)?;
        transaction
            .commit()
            .map_err(|error| write_error(&db_path, error))?;
        Ok(id)
    }

    /// Loads every item in id order. With `with_values` each content carries its bytes — inline
    /// from the column, otherwise from the blob file (TASK-1.1.2).
    pub fn load_items(&self, with_values: bool) -> Result<Vec<StoredItem>, StoreError> {
        let mut statement = self.connection.prepare(
            "SELECT id, application, first_copied_at, last_copied_at, number_of_copies, pin, title, title_is_alias
             FROM items ORDER BY id",
        )?;
        let items = statement
            .query_map([], |row| {
                Ok(StoredItem {
                    id: row.get(0)?,
                    application: row.get(1)?,
                    first_copied_at: row.get(2)?,
                    last_copied_at: row.get(3)?,
                    number_of_copies: row.get(4)?,
                    pin: row.get(5)?,
                    title: row.get(6)?,
                    title_is_alias: row.get(7)?,
                    contents: Vec::new(),
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        drop(statement);

        let mut items = items;
        for item in &mut items {
            item.contents = contents_of(&self.connection, item.id)?;
        }
        for item in &mut items {
            for content in &mut item.contents {
                if with_values {
                    if content.value.is_none() {
                        content.value = Some(blobs::read_blob(&self.dir, &content.hash)?);
                    }
                } else {
                    content.value = None;
                }
            }
        }
        Ok(items)
    }

    /// Loads a single item by id. Returns `Ok(None)` if the item does not exist (TASK-2.3.1).
    pub fn load_item(&self, id: i64, with_values: bool) -> Result<Option<StoredItem>, StoreError> {
        let mut statement = self.connection.prepare(
            "SELECT id, application, first_copied_at, last_copied_at, number_of_copies, pin, title, title_is_alias
             FROM items WHERE id = ?1",
        )?;
        let mut rows = statement.query([id])?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        let mut item = StoredItem {
            id: row.get(0)?,
            application: row.get(1)?,
            first_copied_at: row.get(2)?,
            last_copied_at: row.get(3)?,
            number_of_copies: row.get(4)?,
            pin: row.get(5)?,
            title: row.get(6)?,
            title_is_alias: row.get(7)?,
            contents: Vec::new(),
        };
        drop(rows);
        drop(statement);

        item.contents = contents_of(&self.connection, item.id)?;
        for content in &mut item.contents {
            if with_values {
                if content.value.is_none() {
                    content.value = Some(blobs::read_blob(&self.dir, &content.hash)?);
                }
            } else {
                content.value = None;
            }
        }
        Ok(Some(item))
    }

    /// The bytes of one content row: inline from `value`, otherwise from its blob file
    /// (TASK-1.1.2).
    pub fn read_content(&self, item_id: i64, mime_type: &str) -> Result<Vec<u8>, StoreError> {
        read_content_conn(&self.connection, &self.dir, item_id, mime_type)
    }

    /// The bytes of a content by its hash, whichever item holds it now: a merge (§5.2) moves
    /// contents to a new item id while the clipboard still serves the old one (MC-20, 2026-10-20).
    pub fn read_content_by_hash(
        &self,
        hash: &[u8; 32],
        mime_type: &str,
    ) -> Result<Vec<u8>, StoreError> {
        let value = self.connection.query_row(
            "SELECT value FROM contents WHERE hash = ?1 AND mime_type = ?2 LIMIT 1",
            params![hash.as_slice(), mime_type],
            |row| row.get::<_, Option<Vec<u8>>>(0),
        )?;
        match value {
            Some(bytes) => Ok(bytes),
            None => blobs::read_blob(&self.dir, hash),
        }
    }
}

pub(crate) fn read_content_conn(
    connection: &Connection,
    dir: &Path,
    item_id: i64,
    mime_type: &str,
) -> Result<Vec<u8>, StoreError> {
    let (hash, value) = connection.query_row(
        "SELECT hash, value FROM contents WHERE item_id = ?1 AND mime_type = ?2",
        params![item_id, mime_type],
        |row| Ok((hash_from_row(row, 0)?, row.get::<_, Option<Vec<u8>>>(1)?)),
    )?;
    match value {
        Some(bytes) => Ok(bytes),
        None => blobs::read_blob(dir, &hash),
    }
}

/// Hashes each content and writes the blob of every payload over the inline threshold
/// (TASK-1.1.2). Returns `(hash, inline)` per content, in order.
pub(crate) fn prepare_contents(
    store: &Store,
    contents: &[Content],
) -> Result<Vec<([u8; 32], bool)>, StoreError> {
    let mut prepared = Vec::with_capacity(contents.len());
    for content in contents {
        let hash = *blake3::hash(&content.bytes).as_bytes();
        let inline = content.bytes.len() <= blobs::INLINE_MAX;
        if !inline {
            blobs::write_blob(&store.dir, &hash, &content.bytes)?;
        }
        prepared.push((hash, inline));
    }
    Ok(prepared)
}

/// Inserts the item row and one content row per prepared content — the fresh-item half of
/// `Store::insert_item` and of `History::add`; the caller owns the transaction (TASK-1.1.3).
pub(crate) fn insert_item_rows(
    transaction: &Transaction,
    item: &NewItem,
    prepared: &[([u8; 32], bool)],
    db_path: &Path,
) -> Result<i64, StoreError> {
    let ocr_state = initial_ocr_state(item);
    let id = insert_item_row(transaction, item, db_path, 0, ocr_state)?;
    for ((hash, inline), content) in prepared.iter().zip(&item.contents) {
        let stored: Option<&Vec<u8>> = inline.then_some(&content.bytes);
        transaction
            .execute(
                "INSERT INTO contents (item_id, mime_type, hash, size, value)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    id,
                    content.mime_type,
                    hash.as_slice(),
                    content.bytes.len() as i64,
                    stored,
                ],
            )
            .map_err(|error| write_error(db_path, error))?;
    }
    Ok(id)
}

/// Inserts the item row and copies the superseded item's content rows — the merge's
/// `transferContents` (TASK-1.1.3; PROJECT-PLAN §5.2). The copy keeps every hash, so
/// blob-backed contents keep pointing at the same files.
pub(crate) fn insert_merged_item(
    transaction: &Transaction,
    item: &NewItem,
    contents_from: i64,
    db_path: &Path,
) -> Result<i64, StoreError> {
    let ocr_state = initial_ocr_state(item);
    let id = insert_item_row(transaction, item, db_path, contents_from, ocr_state)?;
    // §5.2's merge keeps the old item's recognition: a recognised image stays `1` (its title is
    // carried too) and a waiting one keeps its turn (TASK-3.1.4).
    transaction
        .execute(
            "UPDATE items SET ocr_state = COALESCE((SELECT ocr_state FROM items WHERE id = ?2), ?3) WHERE id = ?1",
            params![id, contents_from, ocr_state],
        )
        .map_err(|error| write_error(db_path, error))?;
    transaction
        .execute(
            "INSERT INTO contents (item_id, mime_type, hash, size, value)
             SELECT ?1, mime_type, hash, size, value FROM contents WHERE item_id = ?2 ORDER BY id",
            params![id, contents_from],
        )
        .map_err(|error| write_error(db_path, error))?;
    Ok(id)
}

/// Deletes items by id; contents cascade, blob files are not touched — the caller sweeps orphans
/// after the commit (TASK-1.1.3).
pub(crate) fn delete_items(
    connection: &Connection,
    db_path: &Path,
    ids: &[i64],
) -> Result<(), StoreError> {
    for id in ids {
        connection
            .execute("DELETE FROM items WHERE id = ?1", [id])
            .map_err(|error| write_error(db_path, error))?;
    }
    Ok(())
}

/// §5.3 rule 6's per-row title update, inside the caller's transaction (TASK-1.2.2).
pub(crate) fn update_title(
    connection: &Connection,
    db_path: &Path,
    id: i64,
    title: &str,
) -> Result<(), StoreError> {
    connection
        .execute(
            "UPDATE items SET title = ?1 WHERE id = ?2",
            params![title, id],
        )
        .map_err(|error| write_error(db_path, error))?;
    Ok(())
}

pub(crate) fn update_pin(
    connection: &Connection,
    db_path: &Path,
    id: i64,
    pin: Option<&str>,
) -> Result<(), StoreError> {
    connection
        .execute("UPDATE items SET pin = ?1 WHERE id = ?2", params![pin, id])
        .map_err(|error| write_error(db_path, error))?;
    Ok(())
}

pub(crate) fn pin_of(
    connection: &Connection,
    id: i64,
) -> Result<Option<Option<String>>, StoreError> {
    use rusqlite::OptionalExtension;
    Ok(connection
        .query_row("SELECT pin FROM items WHERE id = ?1", [id], |row| {
            row.get(0)
        })
        .optional()?)
}

pub(crate) fn item_meta_and_contents(
    connection: &Connection,
    id: i64,
) -> Result<Option<(String, bool, Vec<StoredContent>)>, StoreError> {
    use rusqlite::OptionalExtension;
    let Some((title, title_is_alias)): Option<(String, bool)> = connection
        .query_row(
            "SELECT title, title_is_alias FROM items WHERE id = ?1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?
    else {
        return Ok(None);
    };
    let mut contents = contents_of(connection, id)?;
    for content in &mut contents {
        content.value = None;
    }
    Ok(Some((title, title_is_alias, contents)))
}

pub(crate) fn update_title_and_alias(
    connection: &Connection,
    db_path: &Path,
    id: i64,
    title: &str,
    title_is_alias: bool,
) -> Result<(), StoreError> {
    connection
        .execute(
            "UPDATE items SET title = ?1, title_is_alias = ?2 WHERE id = ?3",
            params![title, title_is_alias, id],
        )
        .map_err(|error| write_error(db_path, error))?;
    Ok(())
}

pub(crate) fn replace_item_contents(
    connection: &Connection,
    db_path: &Path,
    item_id: i64,
    content: &Content,
    prepared: ([u8; 32], bool),
) -> Result<(), StoreError> {
    connection
        .execute("DELETE FROM contents WHERE item_id = ?1", [item_id])
        .map_err(|error| write_error(db_path, error))?;
    let (hash, inline) = prepared;
    let stored: Option<&Vec<u8>> = inline.then_some(&content.bytes);
    connection
        .execute(
            "INSERT INTO contents (item_id, mime_type, hash, size, value)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                item_id,
                content.mime_type,
                hash.as_slice(),
                content.bytes.len() as i64,
                stored,
            ],
        )
        .map_err(|error| write_error(db_path, error))?;
    Ok(())
}

/// Clear: deletes every unpinned item, pins stay (TASK-1.1.4; §5.4).
pub(crate) fn delete_unpinned(connection: &Connection, db_path: &Path) -> Result<(), StoreError> {
    connection
        .execute("DELETE FROM items WHERE pin IS NULL", [])
        .map_err(|error| write_error(db_path, error))?;
    Ok(())
}

/// Clear all: deletes every item (TASK-1.1.4; §5.4); the caller empties `pin_order` in the same
/// transaction.
pub(crate) fn delete_all(connection: &Connection, db_path: &Path) -> Result<(), StoreError> {
    connection
        .execute("DELETE FROM items", [])
        .map_err(|error| write_error(db_path, error))?;
    Ok(())
}

/// Every item holding a content with this `(mime_type, hash)` — the `contents_hash` narrowing of
/// §5.2's supersede search, metadata only (TASK-1.1.3).
pub(crate) fn items_with_content(
    connection: &Connection,
    mime_type: &str,
    hash: &[u8; 32],
) -> Result<Vec<StoredItem>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT id, application, first_copied_at, last_copied_at, number_of_copies, pin, title, title_is_alias
         FROM items WHERE id IN (SELECT item_id FROM contents WHERE mime_type = ?1 AND hash = ?2)
         ORDER BY id",
    )?;
    let items = statement
        .query_map(params![mime_type, hash.as_slice()], |row| {
            Ok(StoredItem {
                id: row.get(0)?,
                application: row.get(1)?,
                first_copied_at: row.get(2)?,
                last_copied_at: row.get(3)?,
                number_of_copies: row.get(4)?,
                pin: row.get(5)?,
                title: row.get(6)?,
                title_is_alias: row.get(7)?,
                contents: Vec::new(),
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    drop(statement);

    let mut items = items;
    for item in &mut items {
        item.contents = contents_of(connection, item.id)?;
    }
    Ok(items)
}

/// Every item's order fields — `load_items` without the contents, for the trim and the supersede
/// search (TASK-1.1.3).
pub(crate) fn order_keys(connection: &Connection) -> Result<Vec<OrderKey>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT id, pin, first_copied_at, last_copied_at, number_of_copies FROM items ORDER BY id",
    )?;
    let keys = statement
        .query_map([], |row| {
            Ok(OrderKey {
                id: row.get(0)?,
                pin: row.get(1)?,
                first_copied_at: row.get(2)?,
                last_copied_at: row.get(3)?,
                number_of_copies: row.get(4)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(keys)
}

/// `(id, letter)` for every pinned item, `""` included — the held set of the pin-order repair
/// (TASK-1.1.3).
pub(crate) fn pinned_letters(connection: &Connection) -> Result<Vec<(i64, String)>, StoreError> {
    let mut statement =
        connection.prepare("SELECT id, pin FROM items WHERE pin IS NOT NULL ORDER BY id")?;
    let held = statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(held)
}

/// Total bytes across all `contents` rows, pinned and unpinned alike (§5.4, D22; TASK-2.1.5).
pub(crate) fn total_bytes(connection: &Connection) -> Result<u64, StoreError> {
    let total: i64 =
        // a negative size (a hand-edited or damaged row) counts as 0, never makes the whole total 0
        // and switches the budget off (Phase-2.1 security review L3)
        connection.query_row("SELECT COALESCE(SUM(MAX(size, 0)), 0) FROM contents", [], |row| {
            row.get(0)
        })?;
    Ok(u64::try_from(total).unwrap_or(0))
}

/// Total `contents.size` per item for every unpinned item (`pin IS NULL`), keyed by `items.id`
/// (TASK-2.1.5).
pub(crate) fn unpinned_item_sizes(
    connection: &Connection,
) -> Result<std::collections::HashMap<i64, u64>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT i.id, COALESCE(SUM(MAX(c.size, 0)), 0)
         FROM items i
         LEFT JOIN contents c ON c.item_id = i.id
         WHERE i.pin IS NULL
         GROUP BY i.id",
    )?;
    let sizes = statement
        .query_map([], |row| {
            let id: i64 = row.get(0)?;
            let size: i64 = row.get(1)?;
            Ok((id, u64::try_from(size).unwrap_or(0)))
        })?
        .collect::<Result<std::collections::HashMap<_, _>, _>>()?;
    Ok(sizes)
}

/// An `IMMEDIATE` transaction with the same write-error mapping as every store write
/// (TASK-1.1.3).
pub(crate) fn begin_immediate<'a>(
    connection: &'a Connection,
    db_path: &Path,
) -> Result<Transaction<'a>, StoreError> {
    Transaction::new_unchecked(connection, TransactionBehavior::Immediate)
        .map_err(|error| write_error(db_path, error))
}

/// §5.3-A: a PNG starts waiting for OCR — the only type `ocr_queue` reads (TASK-3.1.4-R1);
/// everything else has nothing to recognise.
fn initial_ocr_state(item: &NewItem) -> i64 {
    if item
        .contents
        .iter()
        .any(|content| content.mime_type == "image/png")
    {
        0
    } else {
        2
    }
}

fn insert_item_row(
    connection: &Connection,
    item: &NewItem,
    db_path: &Path,
    id_floor: i64,
    ocr_state: i64,
) -> Result<i64, StoreError> {
    // Row ids restart once the table empties (schema v1 has no AUTOINCREMENT), so a merge pins
    // its new row above the superseded one — D17's "newer row first" must hold even when the old
    // row was the newest (TASK-1.1.3).
    let next: i64 = connection
        .query_row("SELECT COALESCE(MAX(id), 0) + 1 FROM items", [], |row| {
            row.get(0)
        })
        .map_err(|error| write_error(db_path, error))?;
    let id = next.max(id_floor + 1);
    connection
        .execute(
            "INSERT INTO items (id, application, first_copied_at, last_copied_at, number_of_copies, pin, title, title_is_alias, ocr_state)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                id,
                item.application,
                item.first_copied_at,
                item.last_copied_at,
                item.number_of_copies,
                item.pin,
                item.title,
                item.title_is_alias,
                ocr_state,
            ],
        )
        .map_err(|error| write_error(db_path, error))?;
    Ok(id)
}

fn contents_of(connection: &Connection, item_id: i64) -> Result<Vec<StoredContent>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT mime_type, hash, size, value FROM contents WHERE item_id = ?1 ORDER BY id",
    )?;
    let contents = statement
        .query_map([item_id], |row| {
            Ok(StoredContent {
                mime_type: row.get(0)?,
                hash: hash_from_row(row, 1)?,
                size: row.get(2)?,
                value: row.get(3)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(contents)
}

fn hash_from_row(row: &Row, index: usize) -> rusqlite::Result<[u8; 32]> {
    let hash: Vec<u8> = row.get(index)?;
    hash.try_into().map_err(|_| {
        rusqlite::Error::FromSqlConversionFailure(
            index,
            rusqlite::types::Type::Blob,
            "contents.hash is not 32 bytes".into(),
        )
    })
}

/// The four result codes §15 item 10 names become `Write` (capture pauses, resumes on the next
/// successful write); every other SQLite failure stays `Sqlite` (TASK-1.1.2).
pub(crate) fn write_error(db_path: &Path, error: rusqlite::Error) -> StoreError {
    use rusqlite::ErrorCode;
    let is_disk_full = matches!(
        &error,
        rusqlite::Error::SqliteFailure(ffi_error, _) if ffi_error.code == ErrorCode::DiskFull
    );
    let is_write_failure = is_disk_full
        || matches!(
            &error,
            rusqlite::Error::SqliteFailure(ffi_error, _)
                if matches!(
                    ffi_error.code,
                    ErrorCode::ReadOnly | ErrorCode::SystemIoFailure | ErrorCode::CannotOpen
                )
        );
    if is_write_failure {
        let source = if is_disk_full {
            std::io::Error::new(std::io::ErrorKind::StorageFull, error)
        } else {
            std::io::Error::other(error)
        };
        StoreError::Write {
            path: db_path.to_path_buf(),
            source,
        }
    } else {
        StoreError::Sqlite(error)
    }
}
