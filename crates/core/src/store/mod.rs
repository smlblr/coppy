//! The history store: safe data-directory resolution, file permissions and the schema migration
//! runner (TASK-0.1.3; PROJECT-PLAN §4.1–§4.2).

pub mod blobs;
mod history;
mod items;
mod migrations;

pub use history::{
    AddOutcome, Checkpoint, ClearOutcome, ContentKinds, Edit, EditOutcome, History,
    HistorySettings, PinOutcome, Reason, STORE_BYTES_CEILING, Summary,
};
pub use items::{ContentLocation, StoredContent, StoredItem};

use std::fs::{self, DirBuilder, OpenOptions};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags};

use crate::clock::Clock;

/// The database file name inside the data directory (PROJECT-PLAN §4.1).
pub const DB_FILENAME: &str = "history.sqlite3";

/// How long a statement waits for another connection's lock before reporting busy.
pub(crate) const BUSY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

const DIR_MODE: u32 = 0o700;
const FILE_MODE: u32 = 0o600;

/// Store faults. Messages may name a file path and a SQLite code, never a value, a title or a
/// MIME payload; a later mapping onto the D-Bus `Error` must use a generic message, not
/// `Display` (API-CONTRACT → Data exposure; TASK-1.1.2).
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("cannot use {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("cannot write {path}: {source}")]
    Write {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("{path} is corrupt: {reason}")]
    Corrupt { path: PathBuf, reason: String },
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
    #[error("journal_mode is {0}, not wal — this filesystem refuses WAL")]
    NotWal(String),
    #[error("database schema version {found} is newer than this build supports ({supported})")]
    NewerSchema { found: i64, supported: i64 },
    #[error("database schema version {0} is negative — not a Linuxxy database")]
    InvalidSchema(i64),
    #[error("neither XDG_DATA_HOME nor HOME is an absolute path")]
    NoDataDir,
    #[error("secure_delete reads back as {0}, not 1 — cleared items would stay readable")]
    SecureDeleteOff(i64),
}

impl StoreError {
    /// A loggable name for the error. Its `Display` can carry a blob path, i.e. a content hash,
    /// so logs use this instead (PROJECT-PLAN §16.5).
    pub fn kind(&self) -> &'static str {
        match self {
            StoreError::Io { .. } => "io",
            StoreError::Write { .. } => "write",
            StoreError::Corrupt { .. } => "corrupt",
            StoreError::Sqlite(_) => "sqlite",
            StoreError::NotWal(_) => "not-wal",
            StoreError::NewerSchema { .. } => "newer-schema",
            StoreError::InvalidSchema(_) => "invalid-schema",
            StoreError::NoDataDir => "no-data-dir",
            StoreError::SecureDeleteOff(_) => "secure-delete-off",
        }
    }
}

/// An open history database, already migrated to a schema version this build understands.
pub struct Store {
    connection: Connection,
    dir: PathBuf,
}

impl Store {
    /// Opens the store under `$XDG_DATA_HOME/linuxxy` (default `$HOME/.local/share/linuxxy`).
    pub fn open_default() -> Result<Self, StoreError> {
        Self::open_in(&data_dir().ok_or(StoreError::NoDataDir)?)
    }

    /// Opens the store in an explicit data directory — the one holding `history.sqlite3`. Strict:
    /// a corrupt database is returned as `StoreError::Corrupt`, never repaired here
    /// (TASK-1.1.4). Exactly one sweeping open happens per process, the capture worker's.
    pub fn open_in(dir: &Path) -> Result<Self, StoreError> {
        Self::open_in_internal(dir, true)
    }

    /// Opens the store without sweeping orphan blobs (TASK-1.3.2). Used for all secondary
    /// connections (popup reader, CLI) so an in-flight uncommitted blob written by another
    /// connection is never deleted.
    pub fn open_in_shared(dir: &Path) -> Result<Self, StoreError> {
        Self::open_in_internal(dir, false)
    }

    /// Opens the store strictly read-only for secondary readers (TASK-2.3.1-R1).
    /// Does not sweep orphans, does not run migrations, and does not chmod.
    pub fn open_reader(dir: &Path) -> Result<Self, StoreError> {
        let db_path = dir.join(DB_FILENAME);
        let connection = Connection::open_with_flags(
            &db_path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|error| corrupt_or(&db_path, error))?;
        connection.busy_timeout(BUSY_TIMEOUT)?;
        connection.pragma_update(None, "query_only", true)?;
        Ok(Self {
            connection,
            dir: dir.to_path_buf(),
        })
    }

    fn open_in_internal(dir: &Path, sweep_orphans: bool) -> Result<Self, StoreError> {
        prepare_dir(dir)?;
        let db_path = dir.join(DB_FILENAME);
        let created = !db_path.exists();
        prepare_db_file(&db_path)?;
        let connection = Connection::open(&db_path).map_err(|error| corrupt_or(&db_path, error))?;
        connection.busy_timeout(BUSY_TIMEOUT)?;
        migrations::ensure_supported(&connection)
            .map_err(|error| as_corrupt_or(error, &db_path))?;
        configure(&connection).map_err(|error| as_corrupt_or(error, &db_path))?;
        migrations::run(&connection).map_err(|error| as_corrupt_or(error, &db_path))?;
        quick_check(&connection, &db_path)?;
        blobs::prepare_dir(dir)?;
        // A crash between a blob write and its commit leaves an orphan file, never a dangling
        // row; the sweep runs once per open (PROJECT-PLAN §4.2, TASK-1.1.2).
        // ...but a database created just now references nothing, and sweeping would delete
        // blobs a moved or half-set-aside database still needs (Phase-1.1 review, C-009).
        if !created && sweep_orphans {
            blobs::remove_orphans(&connection, dir)?;
        }
        Ok(Self {
            connection,
            dir: dir.to_path_buf(),
        })
    }

    /// `open_in`, and when the database is `Corrupt` the database, its `-wal`/`-shm` sidecars and
    /// the `blobs/` directory are set aside under a dated name before a fresh store opens
    /// (§15 item 11). A second failure is returned as is — no loop (TASK-1.1.4).
    pub fn open_or_recover(
        dir: &Path,
        clock: &dyn Clock,
    ) -> Result<(Self, Option<PathBuf>), StoreError> {
        match Self::open_in(dir) {
            Ok(store) => Ok((store, None)),
            Err(StoreError::Corrupt { .. }) => {
                let set_aside = set_aside_corrupt(dir, clock)?;
                let store = Self::open_in(dir)?;
                Ok((store, Some(set_aside)))
            }
            Err(other) => Err(other),
        }
    }

    /// Deletes blob files no `contents` row references (TASK-1.1.2). Delete paths call it after
    /// their commit, never inside the transaction (PHASE-1.1-PLAN §2).
    pub fn remove_orphans(&self) -> Result<(), StoreError> {
        blobs::remove_orphans(&self.connection, &self.dir)
    }

    pub fn connection(&self) -> &Connection {
        &self.connection
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Exposes the default data directory (TASK-1.3.2).
    pub fn data_dir() -> Option<PathBuf> {
        data_dir()
    }
}

/// `$XDG_DATA_HOME` when it is absolute, else `$HOME/.local/share` (a relative XDG value is
/// ignored per the spec), with `linuxxy` appended (PROJECT-PLAN §4.1). A relative or missing
/// `HOME` yields `None`: falling back to the working directory would write history anywhere.
pub fn data_dir() -> Option<PathBuf> {
    let absolute = |name| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    let base = absolute("XDG_DATA_HOME")
        .or_else(|| absolute("HOME").map(|home| home.join(".local/share")))?;
    Some(base.join("linuxxy"))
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
        .map_err(|source| io_err(path, source))?;
    // `mode` applies only on creation; a restored or SQLite-created file keeps its old mode.
    tighten(path)?;
    for suffix in ["-wal", "-shm"] {
        let mut sidecar = path.as_os_str().to_owned();
        sidecar.push(suffix);
        match tighten(Path::new(&sidecar)) {
            Err(StoreError::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => {
            }
            other => other?,
        }
    }
    Ok(())
}

fn tighten(path: &Path) -> Result<(), StoreError> {
    fs::set_permissions(path, fs::Permissions::from_mode(FILE_MODE))
        .map_err(|source| io_err(path, source))
}

fn configure(connection: &Connection) -> Result<(), StoreError> {
    connection.busy_timeout(BUSY_TIMEOUT)?;
    let current_mode: String = connection.query_row("PRAGMA journal_mode", [], |row| row.get(0))?;
    if !current_mode.eq_ignore_ascii_case("wal") {
        let mode: String =
            connection.pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get(0))?;
        if !mode.eq_ignore_ascii_case("wal") {
            return Err(StoreError::NotWal(mode));
        }
    }
    connection.pragma_update(None, "synchronous", "NORMAL")?;
    connection.pragma_update(None, "foreign_keys", "ON")?;
    // Freed pages are overwritten, so cleared items do not stay readable in the file (C-004).
    let secure_delete: i64 =
        connection.pragma_update_and_check(None, "secure_delete", "ON", |row| row.get(0))?;
    if secure_delete != 1 {
        return Err(StoreError::SecureDeleteOff(secure_delete));
    }
    Ok(())
}

/// `PRAGMA quick_check` after a successful open: anything but the single row `ok` is corruption
/// (TASK-1.1.4).
fn quick_check(connection: &Connection, db_path: &Path) -> Result<(), StoreError> {
    let result: String = connection
        .query_row("PRAGMA quick_check", [], |row| row.get(0))
        .map_err(|error| corrupt_or(db_path, error))?;
    if result == "ok" {
        Ok(())
    } else {
        Err(StoreError::Corrupt {
            path: db_path.to_path_buf(),
            reason: result,
        })
    }
}

/// `SQLITE_CORRUPT` / `SQLITE_NOTADB`, and nothing else, mark a database corrupt: renaming a
/// history because of a downgrade or a permission error would throw a user's data away
/// (TASK-1.1.4).
fn is_corrupt(error: &rusqlite::Error) -> bool {
    use rusqlite::ErrorCode;
    matches!(
        error,
        rusqlite::Error::SqliteFailure(ffi_error, _)
            if matches!(
                ffi_error.code,
                ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase
            )
    )
}

fn corrupt_or(db_path: &Path, error: rusqlite::Error) -> StoreError {
    if is_corrupt(&error) {
        StoreError::Corrupt {
            path: db_path.to_path_buf(),
            reason: error.to_string(),
        }
    } else {
        StoreError::Sqlite(error)
    }
}

fn as_corrupt_or(error: StoreError, db_path: &Path) -> StoreError {
    match error {
        StoreError::Sqlite(sqlite) => corrupt_or(db_path, sqlite),
        other => other,
    }
}

/// Renames the database, each sidecar and the `blobs/` directory to `*.corrupt-<UTC date>`; a
/// second corruption the same day gets `.2`, `.3`, … before the sidecar suffix (TASK-1.1.4).
fn set_aside_corrupt(dir: &Path, clock: &dyn Clock) -> Result<PathBuf, StoreError> {
    let date = utc_date(clock.now_ms());
    let mut counter = 1u32;
    let (target, blobs_target) = loop {
        let suffix = if counter == 1 {
            format!(".corrupt-{date}")
        } else {
            format!(".corrupt-{date}.{counter}")
        };
        let db_target = dir.join(format!("{DB_FILENAME}{suffix}"));
        let blobs_target = dir.join(format!("blobs{suffix}"));
        let taken = db_target.exists()
            || dir.join(format!("{DB_FILENAME}{suffix}-wal")).exists()
            || dir.join(format!("{DB_FILENAME}{suffix}-shm")).exists()
            || blobs_target.exists();
        if !taken {
            break (db_target, blobs_target);
        }
        counter += 1;
    };

    // Blobs and sidecars first, the database last: until the database moves, a crash leaves it
    // corrupt in place and the next start sets it aside again — never a fresh store whose
    // sweep deletes the old blobs (Phase-1.1 review, C-009).
    let blobs = blobs::dir(dir);
    if blobs.is_dir() {
        fs::rename(&blobs, &blobs_target).map_err(|source| io_err(&blobs, source))?;
    }
    let db_path = dir.join(DB_FILENAME);
    for suffix in ["-wal", "-shm"] {
        let from = PathBuf::from(format!("{}{suffix}", db_path.display()));
        if from.exists() {
            let to = PathBuf::from(format!("{}{suffix}", target.display()));
            fs::rename(&from, &to).map_err(|source| io_err(&from, source))?;
        }
    }
    fs::rename(&db_path, &target).map_err(|source| io_err(&db_path, source))?;
    fs::File::open(dir)
        .and_then(|directory| directory.sync_all())
        .map_err(|source| io_err(dir, source))?;
    Ok(target)
}

/// `YYYY-MM-DD` in UTC from epoch milliseconds — civil-from-days, so no date crate is needed
/// (TASK-1.1.4).
fn utc_date(now_ms: i64) -> String {
    let days = now_ms.div_euclid(86_400_000);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_part = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_part + 2) / 5 + 1;
    let month = if month_part < 10 {
        month_part + 3
    } else {
        month_part - 9
    };
    let year = if month <= 2 { year + 1 } else { year };
    format!("{year:04}-{month:02}-{day:02}")
}

/// Matches the file and directory names produced by `set_aside_corrupt` (C-010, TASK-2.3.6).
pub fn is_set_aside_name(name: &str) -> bool {
    let (rest, is_db) = if let Some(stripped) = name.strip_prefix("history.sqlite3.corrupt-") {
        (stripped, true)
    } else if let Some(stripped) = name.strip_prefix("blobs.corrupt-") {
        (stripped, false)
    } else {
        return false;
    };

    let rest = if is_db {
        if let Some(s) = rest.strip_suffix("-wal") {
            s
        } else if let Some(s) = rest.strip_suffix("-shm") {
            s
        } else {
            rest
        }
    } else {
        rest
    };

    let (date_str, counter_part) = match rest.split_once('.') {
        Some((d, c)) => (d, Some(c)),
        None => (rest, None),
    };

    if !is_valid_date(date_str) {
        return false;
    }

    if let Some(counter) = counter_part {
        if counter.is_empty()
            || !counter.chars().all(|ch| ch.is_ascii_digit())
            || counter.starts_with('0')
        {
            return false;
        }
    }

    true
}

fn is_valid_date(s: &str) -> bool {
    let parts: Vec<&str> = s.split('-').collect();
    if parts.len() != 3 {
        return false;
    }
    if parts[0].len() != 4 || !parts[0].chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    if parts[1].len() != 2 || !parts[1].chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    if parts[2].len() != 2 || !parts[2].chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    let month: u32 = parts[1].parse().unwrap_or(0);
    let day: u32 = parts[2].parse().unwrap_or(0);
    (1..=12).contains(&month) && (1..=31).contains(&day)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::{DB_FILENAME, set_aside_corrupt, utc_date};
    use crate::clock::Clock;

    struct Fixed(i64);

    impl Clock for Fixed {
        fn now_ms(&self) -> i64 {
            self.0
        }
    }

    #[test]
    fn utc_date_formats_epoch_milliseconds() {
        assert_eq!(utc_date(0), "1970-01-01");
        assert_eq!(utc_date(1_700_000_000_000), "2023-11-14");
        assert_eq!(utc_date(1_700_000_000_000 - 86_400_000), "2023-11-13");
        assert_eq!(utc_date(-86_400_000), "1969-12-31");
    }

    #[test]
    fn set_aside_renames_the_sidecars_and_the_blob_directory() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("linuxxy");
        std::fs::create_dir_all(&dir).unwrap();
        for name in [DB_FILENAME, "history.sqlite3-wal", "history.sqlite3-shm"] {
            std::fs::write(dir.join(name), b"junk").unwrap();
        }
        std::fs::create_dir_all(dir.join("blobs/ab")).unwrap();
        std::fs::write(dir.join("blobs/ab/blob"), b"data").unwrap();

        let target = set_aside_corrupt(&dir, &Fixed(1_700_000_000_000)).unwrap();
        assert_eq!(target, dir.join("history.sqlite3.corrupt-2023-11-14"));
        assert!(dir.join("history.sqlite3.corrupt-2023-11-14").is_file());
        assert!(dir.join("history.sqlite3.corrupt-2023-11-14-wal").is_file());
        assert!(dir.join("history.sqlite3.corrupt-2023-11-14-shm").is_file());
        assert!(dir.join("blobs.corrupt-2023-11-14/ab/blob").is_file());
        assert!(!dir.join(DB_FILENAME).exists());
        assert!(!dir.join("blobs").exists());

        // a second set-aside the same day gets `.2` before the sidecar suffix
        std::fs::write(dir.join(DB_FILENAME), b"junk").unwrap();
        std::fs::write(dir.join("history.sqlite3-wal"), b"junk").unwrap();
        let second = set_aside_corrupt(&dir, &Fixed(1_700_000_000_000)).unwrap();
        assert_eq!(second, dir.join("history.sqlite3.corrupt-2023-11-14.2"));
        assert!(
            dir.join("history.sqlite3.corrupt-2023-11-14.2-wal")
                .is_file()
        );
    }

    #[test]
    fn set_aside_matcher_accepts_valid_names_and_rejects_unrelated() {
        use super::is_set_aside_name;

        // Valid database set-aside names and sidecars
        assert!(is_set_aside_name("history.sqlite3.corrupt-2026-10-18"));
        assert!(is_set_aside_name("history.sqlite3.corrupt-2026-10-18-wal"));
        assert!(is_set_aside_name("history.sqlite3.corrupt-2026-10-18-shm"));
        assert!(is_set_aside_name("history.sqlite3.corrupt-2026-10-18.2"));
        assert!(is_set_aside_name(
            "history.sqlite3.corrupt-2026-10-18.2-wal"
        ));
        assert!(is_set_aside_name(
            "history.sqlite3.corrupt-2026-10-18.2-shm"
        ));
        assert!(is_set_aside_name("history.sqlite3.corrupt-2026-10-18.15"));

        // Valid blobs set-aside directory names
        assert!(is_set_aside_name("blobs.corrupt-2026-10-18"));
        assert!(is_set_aside_name("blobs.corrupt-2026-10-18.2"));
        assert!(is_set_aside_name("blobs.corrupt-2026-10-18.15"));

        // Unrelated or malformed names
        assert!(!is_set_aside_name("history.sqlite3"));
        assert!(!is_set_aside_name("history.sqlite3.bak"));
        assert!(!is_set_aside_name("notes.txt"));
        assert!(!is_set_aside_name("blobs"));
        assert!(!is_set_aside_name("blobs.corrupt-notes"));
        assert!(!is_set_aside_name("blobs.corrupt-2026-10-18-wal"));
        assert!(!is_set_aside_name("history.sqlite3.corrupt-2026-10-18.0"));
        assert!(!is_set_aside_name("history.sqlite3.corrupt-2026-99-99"));
        assert!(!is_set_aside_name("history.sqlite3.corrupt-"));
    }
}
