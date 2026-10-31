//! `launch-at-login`'s effect: a per-user override of the package's autostart entry (ADR-023).

use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::Path;

use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use tracing::{info, warn};

const FILE_NAME: &str = "io.github.smlblr.Coppy-autostart.desktop";
const OVERRIDE: &str =
    "[Desktop Entry]\nType=Application\nName=Coppy\nHidden=true\nX-Coppy-Managed=true\n";

/// Reconciles `$config_home/autostart/<entry>` with the key: *off* writes the hiding override,
/// *on* removes it. Only a file carrying `X-Coppy-Managed=true` is ever replaced or removed; a
/// file the user wrote stays as it is (their own override wins, and it may be the one they want).
pub fn reconcile(enabled: bool, config_home: &Path) -> io::Result<()> {
    let dir = config_home.join("autostart");
    let path = dir.join(FILE_NAME);
    let existing = read_entry(&path)?;
    if let Some(text) = &existing {
        if !is_managed(text) {
            info!("autostart: a user file overrides launch-at-login ({FILE_NAME})");
            return Ok(());
        }
    }
    if enabled {
        return match fs::remove_file(&path) {
            Err(err)
                if !matches!(
                    err.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                Err(err)
            }
            _ => Ok(()),
        };
    }
    if existing.as_deref() == Some(OVERRIDE) {
        return Ok(());
    }
    write_override(&dir, &path)
}

/// The entry's text; `None` when nothing is there. Anything that is not a regular file (a symlink,
/// a FIFO, a directory) or cannot be read is a file the user put there: it reads as empty, so it
/// carries no marker, and it is never opened (a FIFO would block start-up).
fn read_entry(path: &Path) -> io::Result<Option<String>> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err)
            if matches!(
                err.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            return Ok(None);
        }
        Err(err) => return Err(err),
    };
    if !meta.is_file() {
        return Ok(Some(String::new()));
    }
    let mut text = String::new();
    match fs::File::open(path).and_then(|file| file.take(4096).read_to_string(&mut text)) {
        Ok(_) => Ok(Some(text)),
        Err(_) => Ok(Some(String::new())),
    }
}

/// `X-Coppy-Managed=true` inside `[Desktop Entry]`, as a key file reads it.
fn is_managed(text: &str) -> bool {
    let mut in_entry = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
        } else if in_entry
            && line.split_once('=').is_some_and(|(key, value)| {
                key.trim() == "X-Coppy-Managed" && value.trim() == "true"
            })
        {
            return true;
        }
    }
    false
}

/// Temp file, `fsync`, rename: a reader never sees half a file, and a failure leaves none behind.
fn write_override(dir: &Path, path: &Path) -> io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o755)
        .create(dir)?;
    let tmp = dir.join(format!("{FILE_NAME}.tmp-{}", std::process::id()));
    let written = (|| {
        // `create_new` never follows a symlink planted at the name; a leftover of a killed run goes first.
        let _ = fs::remove_file(&tmp);
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o644)
            .open(&tmp)?;
        file.write_all(OVERRIDE.as_bytes())?;
        file.sync_all()?;
        fs::rename(&tmp, path)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    written
}

/// Applies the key now and on every change. A failure is logged and leaves the key as the user set
/// it: the switch is their choice, the file is its effect, and the next start retries.
pub fn follow(settings: &gio::Settings) {
    follow_in(settings, glib::user_config_dir());
}

fn follow_in(settings: &gio::Settings, config_home: std::path::PathBuf) {
    let apply = move |settings: &gio::Settings| {
        if let Err(err) = reconcile(settings.boolean("launch-at-login"), &config_home) {
            warn!("autostart: could not update the launch-at-login override: {err}");
        }
    };
    apply(settings);
    settings.connect_changed(Some("launch-at-login"), move |settings, _| apply(settings));
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;

    use gtk4::gio;
    use gtk4::prelude::*;

    use super::{FILE_NAME, OVERRIDE, follow_in, reconcile};
    use crate::settings;

    fn entry(dir: &std::path::Path) -> PathBuf {
        dir.join("autostart").join(FILE_NAME)
    }

    #[test]
    fn off_writes_the_hiding_override_with_the_marker_and_mode_0644() {
        let home = tempfile::tempdir().unwrap();
        reconcile(false, home.path()).unwrap();
        let text = fs::read_to_string(entry(home.path())).unwrap();
        assert!(text.contains("Hidden=true") && text.contains("X-Coppy-Managed=true"));
        let mode = fs::metadata(entry(home.path()))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o644);
        let dir_mode = fs::metadata(home.path().join("autostart"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(dir_mode & 0o777, 0o755);
        let leftovers = fs::read_dir(home.path().join("autostart")).unwrap().count();
        assert_eq!(leftovers, 1, "a temp file stayed behind");
    }

    #[test]
    fn on_removes_the_file_this_app_wrote() {
        let home = tempfile::tempdir().unwrap();
        reconcile(false, home.path()).unwrap();
        reconcile(true, home.path()).unwrap();
        assert!(!entry(home.path()).exists());
        reconcile(true, home.path()).unwrap();
    }

    #[test]
    fn on_keeps_a_foreign_file_byte_for_byte() {
        let home = tempfile::tempdir().unwrap();
        fs::create_dir_all(home.path().join("autostart")).unwrap();
        let theirs =
            "[Desktop Entry]\nType=Application\nName=Coppy\nX-GNOME-Autostart-enabled=false\n";
        fs::write(entry(home.path()), theirs).unwrap();
        reconcile(true, home.path()).unwrap();
        assert_eq!(fs::read_to_string(entry(home.path())).unwrap(), theirs);
    }

    #[test]
    fn off_does_not_overwrite_a_foreign_file() {
        let home = tempfile::tempdir().unwrap();
        fs::create_dir_all(home.path().join("autostart")).unwrap();
        let theirs = "[Desktop Entry]\nType=Application\nName=Mine\n";
        fs::write(entry(home.path()), theirs).unwrap();
        reconcile(false, home.path()).unwrap();
        assert_eq!(fs::read_to_string(entry(home.path())).unwrap(), theirs);
    }

    #[test]
    fn a_marker_outside_the_desktop_entry_group_does_not_make_a_file_ours() {
        let home = tempfile::tempdir().unwrap();
        fs::create_dir_all(home.path().join("autostart")).unwrap();
        let theirs = "[Desktop Entry]\nName=Coppy\n[X-Other]\nX-Coppy-Managed=true\n";
        fs::write(entry(home.path()), theirs).unwrap();
        reconcile(true, home.path()).unwrap();
        assert_eq!(fs::read_to_string(entry(home.path())).unwrap(), theirs);
    }

    #[test]
    fn off_twice_is_idempotent() {
        let home = tempfile::tempdir().unwrap();
        reconcile(false, home.path()).unwrap();
        // A past mtime: a rewrite would move it, and two calls microseconds apart would not show it.
        let past = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
        fs::File::options()
            .write(true)
            .open(entry(home.path()))
            .unwrap()
            .set_modified(past)
            .unwrap();
        reconcile(false, home.path()).unwrap();
        assert_eq!(fs::read_to_string(entry(home.path())).unwrap(), OVERRIDE);
        assert_eq!(
            fs::metadata(entry(home.path()))
                .unwrap()
                .modified()
                .unwrap(),
            past
        );
    }

    #[test]
    fn a_marker_that_is_not_true_or_a_symlink_or_a_directory_is_not_ours() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("autostart");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            entry(home.path()),
            "[Desktop Entry]\r\nX-Coppy-Managed=false\r\n",
        )
        .unwrap();
        reconcile(true, home.path()).unwrap();
        assert!(
            entry(home.path()).exists(),
            "a file saying false was removed"
        );
        fs::remove_file(entry(home.path())).unwrap();
        // A symlink to a managed-looking file is the user's link, not the app's file.
        let target = home.path().join("elsewhere.desktop");
        fs::write(&target, OVERRIDE).unwrap();
        std::os::unix::fs::symlink(&target, entry(home.path())).unwrap();
        reconcile(true, home.path()).unwrap();
        assert!(
            fs::symlink_metadata(entry(home.path()))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert!(target.exists());
        fs::remove_file(entry(home.path())).unwrap();
        fs::create_dir(entry(home.path())).unwrap();
        reconcile(true, home.path()).unwrap();
        reconcile(false, home.path()).unwrap();
        assert!(
            entry(home.path()).is_dir(),
            "a directory at the path was replaced"
        );
    }

    #[test]
    fn a_fifo_at_the_path_does_not_block_and_a_stale_temp_file_does_not_stop_the_write() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("autostart");
        fs::create_dir_all(&dir).unwrap();
        let made = std::process::Command::new("mkfifo")
            .arg(entry(home.path()))
            .status()
            .unwrap();
        assert!(made.success());
        reconcile(true, home.path()).unwrap();
        reconcile(false, home.path()).unwrap();
        fs::remove_file(entry(home.path())).unwrap();
        fs::write(
            dir.join(format!("{FILE_NAME}.tmp-{}", std::process::id())),
            "stale",
        )
        .unwrap();
        reconcile(false, home.path()).unwrap();
        assert_eq!(fs::read_to_string(entry(home.path())).unwrap(), OVERRIDE);
    }

    #[test]
    fn an_autostart_path_that_is_a_file_is_an_error_whoever_runs_it() {
        let home = tempfile::tempdir().unwrap();
        fs::write(home.path().join("autostart"), "not a directory").unwrap();
        assert!(
            reconcile(false, home.path()).is_err(),
            "a write under a file passed"
        );
        assert!(
            reconcile(true, home.path()).is_ok(),
            "nothing to remove is not an error"
        );
    }

    /// The `launch-at-login` row of `settings::KEY_EFFECTS` names this test.
    #[test]
    fn launch_at_login_applies_at_start_and_on_every_change() {
        let home = tempfile::tempdir().unwrap();
        let backend = gio::memory_settings_backend_new();
        let settings = gio::Settings::new_full(&settings::schema(), Some(&backend), None);
        settings.set_boolean("launch-at-login", false).unwrap();
        follow_in(&settings, home.path().to_path_buf());
        assert!(
            entry(home.path()).exists(),
            "off at start writes the override"
        );
        settings.set_boolean("launch-at-login", true).unwrap();
        while gtk4::glib::MainContext::default().iteration(false) {}
        assert!(
            !entry(home.path()).exists(),
            "turning it on removes the override"
        );
        settings.set_boolean("launch-at-login", false).unwrap();
        while gtk4::glib::MainContext::default().iteration(false) {}
        assert!(
            entry(home.path()).exists(),
            "turning it off writes it again"
        );
    }

    #[test]
    fn a_failed_write_leaves_the_key_and_the_next_change_retries() {
        let home = tempfile::tempdir().unwrap();
        let blocker = home.path().join("autostart");
        fs::write(&blocker, "not a directory").unwrap();
        let backend = gio::memory_settings_backend_new();
        let settings = gio::Settings::new_full(&settings::schema(), Some(&backend), None);
        settings.set_boolean("launch-at-login", false).unwrap();
        follow_in(&settings, home.path().to_path_buf());
        assert!(
            !settings.boolean("launch-at-login"),
            "the switch flipped back"
        );
        fs::remove_file(&blocker).unwrap();
        settings.set_boolean("launch-at-login", true).unwrap();
        settings.set_boolean("launch-at-login", false).unwrap();
        while gtk4::glib::MainContext::default().iteration(false) {}
        assert!(
            entry(home.path()).exists(),
            "the next change did not write the override"
        );
    }
}
