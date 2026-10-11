//! Numbered migrations tracked in `PRAGMA user_version` (TASK-0.1.3; PROJECT-PLAN §4.2).

use rusqlite::{Connection, Transaction, TransactionBehavior};

use super::StoreError;

// Append only: an edited step never re-runs on existing databases (TASK-0.1.3).
const MIGRATIONS: &[&str] = &[include_str!("schema_v1.sql")];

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
/// so a crash between steps leaves a consistent version.
pub fn run(connection: &Connection) -> Result<(), StoreError> {
    let current = user_version(connection)?;
    for (index, sql) in MIGRATIONS.iter().enumerate().skip(current as usize) {
        let version = index as i64 + 1;
        let tx = Transaction::new_unchecked(connection, TransactionBehavior::Immediate)?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", version)?;
        tx.commit()?;
    }
    Ok(())
}
