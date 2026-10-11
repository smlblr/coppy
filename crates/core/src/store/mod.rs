//! The history store: safe data-directory resolution, file permissions and the schema migration
//! runner (TASK-0.1.3; PROJECT-PLAN §4.1–§4.2).

mod migrations;

use std::fs::{self, DirBuilder, OpenOptions};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use rusqlite::Connection;

/// The database file name inside the data directory (PROJECT-PLAN §4.1).
pub const DB_FILENAME: &str = "history.sqlite3";

const DIR_MODE: u32 = 0o700;
const FILE_MODE: u32 = 0o600;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("cannot use {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
    #[error("journal_mode is {0}, not wal — this filesystem refuses WAL")]
    NotWal(String),
    #[error("database schema version {found} is newer than this build supports ({supported})")]
    NewerSchema { found: i64, supported: i64 },
}

/// An open history database, already migrated to a schema version this build understands.
pub struct Store {
    connection: Connection,
    dir: PathBuf,
}

impl Store {
    /// Opens the store under `$XDG_DATA_HOME/linuxxy` (default `$HOME/.local/share/linuxxy`).
    pub fn open_default() -> Result<Self, StoreError> {
        Self::open_in(&data_dir())
    }

    /// Opens the store in an explicit data directory — the one holding `history.sqlite3`.
    pub fn open_in(dir: &Path) -> Result<Self, StoreError> {
        prepare_dir(dir)?;
        let db_path = dir.join(DB_FILENAME);
        prepare_db_file(&db_path)?;
        let connection = Connection::open(&db_path)?;
        migrations::ensure_supported(&connection)?;
        configure(&connection)?;
        migrations::run(&connection)?;
        Ok(Self {
            connection,
            dir: dir.to_path_buf(),
        })
    }

    pub fn connection(&self) -> &Connection {
        &self.connection
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }
}

/// `$XDG_DATA_HOME` when it is absolute, else `$HOME/.local/share` (a relative XDG value is
/// ignored per the spec), with `linuxxy` appended (PROJECT-PLAN §4.1).
fn data_dir() -> PathBuf {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
        .unwrap_or_else(|| PathBuf::from(".local/share"));
    base.join("linuxxy")
}

fn io_err(path: &Path, source: std::io::Error) -> StoreError {
    StoreError::Io {
        path: path.to_path_buf(),
        source,
    }
}

fn prepare_dir(dir: &Path) -> Result<(), StoreError> {
    DirBuilder::new()
        .recursive(true)
        .mode(DIR_MODE)
        .create(dir)
        .map_err(|source| io_err(dir, source))?;
    // An existing directory keeps its old mode, so tighten it rather than trusting `create`.
    fs::set_permissions(dir, fs::Permissions::from_mode(DIR_MODE))
        .map_err(|source| io_err(dir, source))
}

fn prepare_db_file(path: &Path) -> Result<(), StoreError> {
    // Pre-create the file: letting SQLite create it yields the umask (0644), readable by every
    // local user. The -wal/-shm files inherit this mode (TASK-0.1.3).
    OpenOptions::new()
        .create(true)
        .write(true)
        .mode(FILE_MODE)
        .open(path)
        .map(|_| ())
        .map_err(|source| io_err(path, source))
}

fn configure(connection: &Connection) -> Result<(), StoreError> {
    let mode: String =
        connection.pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get(0))?;
    if !mode.eq_ignore_ascii_case("wal") {
        return Err(StoreError::NotWal(mode));
    }
    connection.pragma_update(None, "synchronous", "NORMAL")?;
    connection.pragma_update(None, "foreign_keys", "ON")?;
    Ok(())
}
