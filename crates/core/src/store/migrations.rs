//! Numbered migrations tracked in `PRAGMA user_version` (TASK-0.1.3; PROJECT-PLAN §4.2).

use rusqlite::{Connection, Transaction, TransactionBehavior};

use super::StoreError;

// Append only: an edited step never re-runs on existing databases (TASK-0.1.3).
const MIGRATIONS: &[&str] = &[
    include_str!("schema_v1.sql"),
    include_str!("schema_v2.sql"),
    include_str!("schema_v3.sql"),
];

fn user_version(connection: &Connection) -> Result<i64, rusqlite::Error> {
    connection.query_row("PRAGMA user_version", [], |row| row.get(0))
}

/// Refuses a database written by a newer build before anything is written to it.
pub fn ensure_supported(connection: &Connection) -> Result<(), StoreError> {
    let found = user_version(connection)?;
    let supported = MIGRATIONS.len() as i64;
    if found < 0 {
        return Err(StoreError::InvalidSchema(found));
    }
    if found > supported {
        return Err(StoreError::NewerSchema { found, supported });
    }
    Ok(())
}

/// Applies every migration above the current version, each in its own `IMMEDIATE` transaction
/// so a crash between steps leaves a consistent version. Foreign keys are off around the steps
/// (SQLite's table-rebuild procedure: `schema_v3.sql` drops `items`, which would otherwise
/// cascade into `contents`) and checked before they are on again.
pub fn run(connection: &Connection) -> Result<(), StoreError> {
    let enforced: i64 = connection.query_row("PRAGMA foreign_keys", [], |row| row.get(0))?;
    connection.pragma_update(None, "foreign_keys", "OFF")?;
    let applied = apply(connection);
    let dangling = applied.and_then(|()| {
        connection
            .prepare("PRAGMA foreign_key_check")?
            .query([])?
            .next()
            .map(|row| row.is_some())
            .map_err(StoreError::from)
    });
    connection.pragma_update(
        None,
        "foreign_keys",
        if enforced == 1 { "ON" } else { "OFF" },
    )?;
    if dangling? {
        return Err(StoreError::InvalidSchema(user_version(connection)?));
    }
    Ok(())
}

fn apply(connection: &Connection) -> Result<(), StoreError> {
    loop {
        let current = user_version(connection)?;
        if current as usize >= MIGRATIONS.len() {
            return Ok(());
        }
        let tx = Transaction::new_unchecked(connection, TransactionBehavior::Immediate)?;
        let inside = user_version(&tx)?;
        if inside >= MIGRATIONS.len() as i64 {
            tx.commit()?;
            return Ok(());
        }
        let index = inside as usize;
        let version = inside + 1;
        let sql = MIGRATIONS[index];
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", version)?;
        tx.commit()?;
    }
}
