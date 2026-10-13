//! Item and content rows: insert, load and read back (TASK-1.1.2; PROJECT-PLAN §4.2).

use std::path::Path;

use rusqlite::{Row, Transaction, TransactionBehavior, params};

use super::{DB_FILENAME, Store, StoreError, blobs};
use crate::content::NewItem;

/// A stored item row with its contents, as `Store::load_items` returns it (§4.2).
#[derive(Debug, Clone, PartialEq, Eq)]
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredContent {
    pub mime_type: String,
    pub hash: [u8; 32],
    pub size: i64,
    pub value: Option<Vec<u8>>,
}

impl Store {
    /// Hashes every content and, when it is over the inline threshold, writes its blob **before**
    /// the transaction — a crash leaves an orphan file, never a row pointing at nothing — then
    /// inserts the item and its contents in one `IMMEDIATE` transaction (TASK-1.1.2).
    pub fn insert_item(&self, item: &NewItem) -> Result<i64, StoreError> {
        let mut hashed = Vec::with_capacity(item.contents.len());
        for content in &item.contents {
            let hash = *blake3::hash(&content.bytes).as_bytes();
            let inline = content.bytes.len() <= blobs::INLINE_MAX;
            if !inline {
                blobs::write_blob(&self.dir, &hash, &content.bytes)?;
            }
            hashed.push((hash, inline));
        }

        let db_path = self.dir.join(DB_FILENAME);
        let transaction =
            Transaction::new_unchecked(&self.connection, TransactionBehavior::Immediate)
                .map_err(|error| write_error(&db_path, error))?;
        transaction
            .execute(
                "INSERT INTO items (application, first_copied_at, last_copied_at, number_of_copies, pin, title, title_is_alias)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    item.application,
                    item.first_copied_at,
                    item.last_copied_at,
                    item.number_of_copies,
                    item.pin,
                    item.title,
                    item.title_is_alias,
                ],
            )
            .map_err(|error| write_error(&db_path, error))?;
        let id = transaction.last_insert_rowid();
        for (content, (hash, inline)) in item.contents.iter().zip(hashed) {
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
                .map_err(|error| write_error(&db_path, error))?;
        }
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
            item.contents = self.load_contents(item.id, with_values)?;
        }
        Ok(items)
    }

    /// The bytes of one content row: inline from `value`, otherwise from its blob file
    /// (TASK-1.1.2).
    pub fn read_content(&self, item_id: i64, mime_type: &str) -> Result<Vec<u8>, StoreError> {
        let (hash, value) = self.connection.query_row(
            "SELECT hash, value FROM contents WHERE item_id = ?1 AND mime_type = ?2",
            params![item_id, mime_type],
            |row| Ok((hash_from_row(row, 0)?, row.get::<_, Option<Vec<u8>>>(1)?)),
        )?;
        match value {
            Some(bytes) => Ok(bytes),
            None => blobs::read_blob(&self.dir, &hash),
        }
    }

    fn load_contents(
        &self,
        item_id: i64,
        with_values: bool,
    ) -> Result<Vec<StoredContent>, StoreError> {
        let mut statement = self.connection.prepare(
            "SELECT mime_type, hash, size, value FROM contents WHERE item_id = ?1 ORDER BY id",
        )?;
        let contents = statement
            .query_map([item_id], |row| {
                Ok(StoredContent {
                    mime_type: row.get(0)?,
                    hash: hash_from_row(row, 1)?,
                    size: row.get(2)?,
                    value: if with_values { row.get(3)? } else { None },
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        drop(statement);

        let mut contents = contents;
        if with_values {
            for content in &mut contents {
                if content.value.is_none() {
                    content.value = Some(blobs::read_blob(&self.dir, &content.hash)?);
                }
            }
        }
        Ok(contents)
    }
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
fn write_error(db_path: &Path, error: rusqlite::Error) -> StoreError {
    use rusqlite::ErrorCode;
    let is_write_failure = matches!(
        &error,
        rusqlite::Error::SqliteFailure(ffi_error, _)
            if matches!(
                ffi_error.code,
                ErrorCode::DiskFull | ErrorCode::ReadOnly | ErrorCode::SystemIoFailure | ErrorCode::CannotOpen
            )
    );
    if is_write_failure {
        StoreError::Write {
            path: db_path.to_path_buf(),
            source: std::io::Error::other(error),
        }
    } else {
        StoreError::Sqlite(error)
    }
}
