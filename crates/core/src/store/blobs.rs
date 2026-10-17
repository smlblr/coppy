//! Blob files: payloads over 256 KiB kept beside the database, named by their BLAKE3 hex
//! (TASK-1.1.2; PROJECT-PLAN §4.1–§4.2).

use std::collections::HashSet;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use rusqlite::Connection;

use super::{StoreError, io_err};

/// Payloads up to and including this many bytes live inline in `contents.value`; anything larger
/// is a blob file (PROJECT-PLAN §4.2).
pub const INLINE_MAX: usize = 262_144;

const DIR_MODE: u32 = 0o700;
const FILE_MODE: u32 = 0o600;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// The `blobs/` directory inside a data directory.
pub fn dir(data_dir: &Path) -> PathBuf {
    data_dir.join("blobs")
}

/// `<data dir>/blobs/<first 2 hex>/<64 hex>` (PROJECT-PLAN §4.1).
pub fn blob_path(data_dir: &Path, hash: &[u8; 32]) -> PathBuf {
    let hex = hex(hash);
    dir(data_dir).join(&hex[..2]).join(hex)
}

/// Creates `blobs/` `0700`. `DirBuilder::mode` is filtered by the umask, so the mode is set
/// explicitly after creation, as M0's `prepare_dir` does (TASK-1.1.2).
pub fn prepare_dir(data_dir: &Path) -> Result<(), StoreError> {
    let dir = dir(data_dir);
    create_dir(&dir)?;
    fs::set_permissions(&dir, fs::Permissions::from_mode(DIR_MODE))
        .map_err(|source| io_err(&dir, source))
}

/// Writes `bytes` to their blob file unless it already exists — identical payloads share one file
/// (PHASE-1.1-PLAN §2). Temp file in the same fan-out directory → `sync_all` → rename →
/// `sync_all` the directory, so a crash never leaves a half blob (PROJECT-PLAN §4.1).
pub fn write_blob(data_dir: &Path, hash: &[u8; 32], bytes: &[u8]) -> Result<(), StoreError> {
    let hex = hex(hash);
    let fan_out = dir(data_dir).join(&hex[..2]);
    let path = fan_out.join(&hex);
    // `symlink_metadata`: a symlink planted at the blob's name is not "the existing blob" — the
    // rename below replaces the link itself (Phase-2.1 security review L1).
    if fs::symlink_metadata(&path).is_ok_and(|meta| meta.file_type().is_file()) {
        ensure_mode(&path, FILE_MODE).map_err(|source| write_err(&path, source))?;
        return Ok(());
    }
    create_dir(&fan_out)?;

    let temp = fan_out.join(format!(
        "{hex}.tmp-{}-{}",
        std::process::id(),
        TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(FILE_MODE)
        .open(&temp)
        .map_err(|source| write_err(&temp, source))?;
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    if let Err(source) = written {
        let _ = fs::remove_file(&temp);
        return Err(write_err(&temp, source));
    }
    if let Err(source) = fs::rename(&temp, &path) {
        let _ = fs::remove_file(&temp);
        return Err(write_err(&path, source));
    }
    File::open(&fan_out)
        .and_then(|directory| directory.sync_all())
        .map_err(|source| write_err(&fan_out, source))
}

/// The bytes of a blob file. A missing file is an `Io` error naming the path — never empty bytes
/// and never a panic (TASK-1.1.2).
pub fn read_blob(data_dir: &Path, hash: &[u8; 32]) -> Result<Vec<u8>, StoreError> {
    let path = blob_path(data_dir, hash);
    fs::read(&path).map_err(|source| io_err(&path, source))
}

/// Deletes every file under `blobs/*/` whose name is not the hex of a `contents` row with
/// `value IS NULL`, and every leftover temp file, and tightens kept fan-out directories (`0700`)
/// and blob files (`0600`) (TASK-1.1.2, TASK-2.1.5). The referenced set is queried once; the
/// callers run it after a commit, never inside a transaction. Unlinked blocks stay on disk —
/// `secure_delete` does not reach blob files (C-004, known limit).
pub fn remove_orphans(connection: &Connection, data_dir: &Path) -> Result<(), StoreError> {
    let mut statement =
        connection.prepare("SELECT DISTINCT hash FROM contents WHERE value IS NULL")?;
    let referenced: HashSet<String> = statement
        .query_map([], |row| {
            let hash: Vec<u8> = row.get(0)?;
            Ok(hex_of(&hash))
        })?
        .collect::<Result<_, _>>()?;
    drop(statement);

    let blobs = dir(data_dir);
    if !blobs.is_dir() {
        return Ok(());
    }
    for fan_out in fs::read_dir(&blobs).map_err(|source| io_err(&blobs, source))? {
        let fan_out = fan_out.map_err(|source| io_err(&blobs, source))?;
        let fan_out_path = fan_out.path();
        if !fan_out
            .file_type()
            .map_err(|source| io_err(&fan_out_path, source))?
            .is_dir()
        {
            continue;
        }
        ensure_mode(&fan_out_path, DIR_MODE).map_err(|source| io_err(&fan_out_path, source))?;
        for file in fs::read_dir(&fan_out_path).map_err(|source| io_err(&fan_out_path, source))? {
            let file = file.map_err(|source| io_err(&fan_out_path, source))?;
            let path = file.path();
            if !file
                .file_type()
                .map_err(|source| io_err(&path, source))?
                .is_file()
            {
                continue;
            }
            let keep = file
                .file_name()
                .to_str()
                .is_some_and(|name| name.len() == 64 && referenced.contains(name));
            if keep {
                ensure_mode(&path, FILE_MODE).map_err(|source| io_err(&path, source))?;
            } else {
                fs::remove_file(&path).map_err(|source| io_err(&path, source))?;
            }
        }
    }
    Ok(())
}

/// Changes the mode through an open descriptor of the very file that was inspected: a symlink is
/// refused, and a path swapped between the check and the open is caught by its inode
/// (Phase-2.1 security review L1).
fn ensure_mode(path: &Path, mode: u32) -> std::io::Result<()> {
    let link = fs::symlink_metadata(path)?;
    if link.file_type().is_symlink() {
        return Err(std::io::Error::other(
            "refusing to change the mode through a symlink",
        ));
    }
    if link.permissions().mode() & 0o777 == mode {
        return Ok(());
    }
    let file = File::open(path)?;
    let opened = file.metadata()?;
    if opened.dev() != link.dev() || opened.ino() != link.ino() {
        return Err(std::io::Error::other(
            "the path changed while its mode was repaired",
        ));
    }
    file.set_permissions(fs::Permissions::from_mode(mode))
}

fn create_dir(path: &Path) -> Result<(), StoreError> {
    DirBuilder::new()
        .recursive(true)
        .mode(DIR_MODE)
        .create(path)
        .map_err(|source| write_err(path, source))?;
    fs::set_permissions(path, fs::Permissions::from_mode(DIR_MODE))
        .map_err(|source| write_err(path, source))
}

fn hex(hash: &[u8; 32]) -> String {
    hex_of(hash)
}

fn hex_of(bytes: &[u8]) -> String {
    let mut hex = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

/// Every failure in the write path is `StoreError::Write`, so the capture side can pause instead
/// of dying (TASK-1.1.2, §15 item 10).
fn write_err(path: &Path, source: std::io::Error) -> StoreError {
    StoreError::Write {
        path: path.to_path_buf(),
        source,
    }
}
