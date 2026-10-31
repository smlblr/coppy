//! `launch-at-login`'s effect: a per-user override of the package's autostart entry (ADR-023).

use std::fs;
use std::io::{self, Write};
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
    let existing = match fs::read_to_string(&path) {
        Ok(text) => Some(text),
        Err(err) if err.kind() == io::ErrorKind::NotFound => None,
        // Unreadable or not UTF-8: not a file this app wrote.
        Err(_) => Some(String::new()),
    };
    if let Some(text) = &existing {
        if !is_managed(text) {
            info!("autostart: a user file overrides launch-at-login ({FILE_NAME})");
            return Ok(());
        }
    }
    if enabled {
        return match fs::remove_file(&path) {
            Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err),
            _ => Ok(()),
        };
    }
    if existing.as_deref() == Some(OVERRIDE) {
        return Ok(());
    }
    write_override(&dir, &path)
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
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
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
        let first = fs::metadata(entry(home.path()))
            .unwrap()
            .modified()
            .unwrap();
        reconcile(false, home.path()).unwrap();
        assert_eq!(fs::read_to_string(entry(home.path())).unwrap(), OVERRIDE);
        assert_eq!(
            fs::metadata(entry(home.path()))
                .unwrap()
                .modified()
                .unwrap(),
            first
        );
    }

    #[test]
    fn a_read_only_autostart_dir_is_an_error_and_leaves_nothing() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("autostart");
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)).unwrap();
        let result = reconcile(false, home.path());
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(result.is_err(), "a write into a read-only directory passed");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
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
    fn a_failed_write_leaves_the_key_as_the_user_set_it() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("autostart");
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)).unwrap();
        let backend = gio::memory_settings_backend_new();
        let settings = gio::Settings::new_full(&settings::schema(), Some(&backend), None);
        settings.set_boolean("launch-at-login", false).unwrap();
        follow_in(&settings, home.path().to_path_buf());
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(
            !settings.boolean("launch-at-login"),
            "the switch flipped back"
        );
    }
}
