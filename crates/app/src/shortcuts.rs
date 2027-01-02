//! The popup shortcut and its holders (TASK-3.2.2, §15 item 8, §16.4 item 3).
//!
//! Discovery is read-only: a scan never writes a keybinding. The two writes exist behind the
//! buttons that name them — "Use Alt+Shift+V" and "Take it from <holder>".

use std::path::PathBuf;

#[cfg(feature = "kde")]
pub mod kde;

use gettextrs::{gettext, pgettext};
use gtk4::gdk;
use gtk4::gio;
use gtk4::gio::prelude::{SettingsExt, SettingsExtManual};
use gtk4::glib::translate::IntoGlib;

pub const EXTENSION_SCHEMA_ID: &str = "org.gnome.shell.extensions.coppy";
pub const POPUP_SHORTCUT: &str = "popup-shortcut";
pub const OFFERED_SHORTCUT: &str = "<Alt><Shift>v";
/// Coppy's own extension: its `popup-shortcut` is the key being checked, never a holder.
pub const OWN_EXTENSION_UUID: &str = "coppy@smlblr.github.io";

pub const KEYBINDING_SCHEMAS: &[&str] = &[
    "org.gnome.desktop.wm.keybindings",
    "org.gnome.shell.keybindings",
    "org.gnome.mutter.keybindings",
    "org.gnome.mutter.wayland.keybindings",
    "org.gnome.settings-daemon.plugins.media-keys",
];

const CUSTOM_KEYBINDINGS: &str = "custom-keybindings";
const CUSTOM_SCHEMA: &str = "org.gnome.settings-daemon.plugins.media-keys.custom-keybinding";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Holder {
    pub schema_id: String,
    pub key: String,
    pub name: String,
    pub accelerators: Vec<String>,
    /// Relocatable custom-keybinding settings path, when this holder is one.
    pub path: Option<String>,
    /// The `schemas/` directory an enabled extension's schema was loaded from: an extension's
    /// schema is not in the system source, so "Take it from …" must write there (TASK-3.2.2-R1).
    pub schema_dir: Option<PathBuf>,
    /// KDE: the KGlobalAccel action and the key it holds; the settings fields above are then empty.
    #[cfg(feature = "kde")]
    pub global: Option<(coppy_desktop::kde::shortcut::Holder, i32)>,
}

/// One enabled extension whose schema could be read, with the directory it came from.
#[derive(Clone, Debug)]
pub struct ExtensionSchema {
    pub schema_id: String,
    pub schema: gio::SettingsSchema,
    pub schema_dir: PathBuf,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Scan {
    pub popup_shortcut: Option<String>,
    pub holders: Vec<Holder>,
}

pub fn normalize(accelerator: &str) -> Option<(i32, u32)> {
    let (key, modifiers) = parse(accelerator)?;
    Some((key.to_lower().into_glib() as i32, modifiers.bits()))
}

fn parse(accelerator: &str) -> Option<(gdk::Key, gdk::ModifierType)> {
    // GTK's parser needs `gtk::init()`, which a non-display unit test must not do. Parse the
    // restricted accelerator syntax the keybinding schemas use instead.
    let mut rest = accelerator;
    let mut modifiers = gdk::ModifierType::empty();
    while let Some(stripped) = rest.strip_prefix('<') {
        let end = stripped.find('>')?;
        let modifier = &stripped[..end];
        modifiers |= match modifier.to_ascii_lowercase().as_str() {
            "shift" => gdk::ModifierType::SHIFT_MASK,
            "control" | "ctrl" | "primary" => gdk::ModifierType::CONTROL_MASK,
            "alt" | "mod1" => gdk::ModifierType::ALT_MASK,
            "super" | "mod4" => gdk::ModifierType::SUPER_MASK,
            "hyper" => gdk::ModifierType::HYPER_MASK,
            "meta" => gdk::ModifierType::META_MASK,
            _ => return None,
        };
        rest = &stripped[end + 1..];
    }
    Some((gdk::Key::from_name(rest)?, modifiers))
}

/// Reads the popup shortcut and every holder of the same normalized accelerator. `backend` is
/// `None` in production and a memory backend in tests; no signal is emitted because nothing is
/// written.
pub fn scan_with(
    source: &gio::SettingsSchemaSource,
    backend: Option<&gio::SettingsBackend>,
    extension: Option<&gio::SettingsSchema>,
    enabled_extension_schemas: &[ExtensionSchema],
) -> Scan {
    let popup = extension.and_then(|schema| {
        let settings = settings_for(schema, backend, None);
        settings
            .strv(POPUP_SHORTCUT)
            .first()
            .map(ToString::to_string)
    });
    let Some(wanted) = popup.as_deref().and_then(normalize) else {
        return Scan {
            popup_shortcut: popup,
            holders: Vec::new(),
        };
    };
    let mut holders = Vec::new();
    for schema_id in KEYBINDING_SCHEMAS {
        let Some(schema) = source.lookup(schema_id, false) else {
            continue;
        };
        let settings = settings_for(&schema, backend, None);
        collect_schema(&settings, schema_id, None, None, wanted, &mut holders);
    }
    if let Some(schema) = source.lookup("org.gnome.settings-daemon.plugins.media-keys", false) {
        let settings = settings_for(&schema, backend, None);
        if let Some(custom_schema) = source.lookup(CUSTOM_SCHEMA, false) {
            for path in settings.strv(CUSTOM_KEYBINDINGS) {
                let custom = settings_for(&custom_schema, backend, Some(path.as_str()));
                let name = custom.string("name");
                let binding = custom.string("binding");
                if let Some(accel) = parse_one(&binding) {
                    if normalize(&accel) == Some(wanted) {
                        holders.push(Holder {
                            schema_id: CUSTOM_SCHEMA.to_string(),
                            key: "binding".to_string(),
                            name: if name.is_empty() {
                                path.to_string()
                            } else {
                                name.to_string()
                            },
                            accelerators: vec![accel],
                            path: Some(path.to_string()),
                            schema_dir: None,
                            #[cfg(feature = "kde")]
                            global: None,
                        });
                    }
                }
            }
        }
    }
    for extension in enabled_extension_schemas {
        let settings = settings_for(&extension.schema, backend, None);
        collect_schema(
            &settings,
            &extension.schema_id,
            None,
            Some(&extension.schema_dir),
            wanted,
            &mut holders,
        );
    }
    Scan {
        popup_shortcut: popup,
        holders,
    }
}

fn settings_for(
    schema: &gio::SettingsSchema,
    backend: Option<&gio::SettingsBackend>,
    path: Option<&str>,
) -> gio::Settings {
    gio::Settings::new_full(schema, backend, path)
}

fn collect_schema(
    settings: &gio::Settings,
    schema_id: &str,
    path: Option<&str>,
    schema_dir: Option<&PathBuf>,
    wanted: (i32, u32),
    holders: &mut Vec<Holder>,
) {
    let Some(schema) = settings.settings_schema() else {
        return;
    };
    for key in schema.list_keys() {
        let key = key.to_string();
        let value_type = schema.key(&key).value_type();
        let values: Vec<String> = if value_type.as_str() == "s" {
            vec![settings.string(&key).to_string()]
        } else if value_type.as_str() == "as" {
            settings
                .strv(&key)
                .iter()
                .map(ToString::to_string)
                .collect()
        } else {
            continue;
        };
        for accelerator in &values {
            if normalize(accelerator) != Some(wanted) {
                continue;
            }
            let summary = schema
                .key(&key)
                .summary()
                .map(|text| text.to_string())
                .filter(|text| !text.is_empty())
                .unwrap_or_else(|| key.clone());
            holders.push(Holder {
                schema_id: schema_id.to_string(),
                key: key.clone(),
                name: summary,
                accelerators: values.clone(),
                path: path.map(ToString::to_string),
                schema_dir: schema_dir.cloned(),
                #[cfg(feature = "kde")]
                global: None,
            });
            break;
        }
    }
}

fn parse_one(value: &str) -> Option<String> {
    normalize(value).map(|_| value.to_string())
}

/// The production scan with its inputs named, so a test can inject the enabled-extension list and
/// the data directories instead of writing the user's dconf or reading outside them.
#[cfg(test)]
pub fn system_with(
    source: &gio::SettingsSchemaSource,
    backend: Option<&gio::SettingsBackend>,
    extension: Option<&gio::SettingsSchema>,
    enabled_extensions: Option<&[String]>,
    data_dirs: &[PathBuf],
) -> Scan {
    let enabled = enabled_extension_schemas(source, backend, enabled_extensions, data_dirs);
    scan_with(source, backend, extension, &enabled)
}

/// `XDG_DATA_HOME` (or `~/.local/share`) then `XDG_DATA_DIRS` (or the two system directories).
fn data_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(data_home) = std::env::var_os("XDG_DATA_HOME") {
        dirs.push(PathBuf::from(data_home));
    } else if let Some(home) = std::env::var_os("HOME") {
        dirs.push(PathBuf::from(home).join(".local/share"));
    }
    for data_dir in std::env::var_os("XDG_DATA_DIRS")
        .map(|dirs| std::env::split_paths(&dirs).collect::<Vec<_>>())
        .unwrap_or_else(|| {
            vec![
                PathBuf::from("/usr/local/share"),
                PathBuf::from("/usr/share"),
            ]
        })
    {
        dirs.push(data_dir);
    }
    dirs
}

fn extension_schema(source: &gio::SettingsSchemaSource) -> Option<gio::SettingsSchema> {
    if let Some(schema) = source.lookup(EXTENSION_SCHEMA_ID, false) {
        return Some(schema);
    }
    for dir in extension_schema_dirs() {
        if !dir.join("gschemas.compiled").is_file() {
            continue;
        }
        if let Ok(local) = gio::SettingsSchemaSource::from_directory(&dir, Some(source), false) {
            if let Some(schema) = local.lookup(EXTENSION_SCHEMA_ID, false) {
                return Some(schema);
            }
        }
    }
    None
}

fn extension_schema_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(data_home) = std::env::var_os("XDG_DATA_HOME") {
        dirs.push(PathBuf::from(data_home));
    } else if let Some(home) = std::env::var_os("HOME") {
        dirs.push(PathBuf::from(home).join(".local/share"));
    }
    for data_dir in std::env::var_os("XDG_DATA_DIRS")
        .map(|dirs| std::env::split_paths(&dirs).collect::<Vec<_>>())
        .unwrap_or_else(|| {
            vec![
                PathBuf::from("/usr/local/share"),
                PathBuf::from("/usr/share"),
            ]
        })
    {
        dirs.push(data_dir);
    }
    if let Ok(root) = std::env::var("CARGO_MANIFEST_DIR") {
        dirs.push(PathBuf::from(root).join("../../gnome-extension/coppy@smlblr.github.io"));
    }
    dirs.into_iter()
        .map(|dir| dir.join("gnome-shell/extensions/coppy@smlblr.github.io/schemas"))
        .chain(std::env::var("CARGO_MANIFEST_DIR").ok().map(|root| {
            PathBuf::from(root).join("../../gnome-extension/coppy@smlblr.github.io/schemas")
        }))
        .collect()
}

/// Every enabled extension whose schema declares a key, read from its own directory under the
/// data dirs. Coppy's own `popup-shortcut` is the key being checked, so its UUID is skipped
/// (TASK-3.2.2-R1: the old path looked one level too deep and found nothing).
#[cfg(test)]
fn enabled_extension_schemas(
    source: &gio::SettingsSchemaSource,
    backend: Option<&gio::SettingsBackend>,
    enabled_extensions: Option<&[String]>,
    data_dirs: &[PathBuf],
) -> Vec<ExtensionSchema> {
    let uuids: Vec<String> = match enabled_extensions {
        Some(uuids) => uuids.to_vec(),
        None => {
            let Some(schema) = source.lookup("org.gnome.shell", false) else {
                return Vec::new();
            };
            settings_for(&schema, backend, None)
                .strv("enabled-extensions")
                .iter()
                .map(ToString::to_string)
                .collect()
        }
    };
    schemas_from(source, located_extensions(&uuids, data_dirs))
}

fn schemas_from(
    source: &gio::SettingsSchemaSource,
    located: Vec<(String, PathBuf)>,
) -> Vec<ExtensionSchema> {
    located
        .into_iter()
        .filter_map(|(schema_id, schema_dir)| {
            let local =
                gio::SettingsSchemaSource::from_directory(&schema_dir, Some(source), false).ok()?;
            let schema = local.lookup(&schema_id, false)?;
            Some(ExtensionSchema {
                schema_id,
                schema,
                schema_dir,
            })
        })
        .collect()
}

/// The longest `metadata.json` read; a real one is a few hundred bytes.
const METADATA_CAP: u64 = 64 * 1024;

/// Every enabled extension's schema id and `schemas/` directory: plain file reads, so the scan
/// can run them off the main loop. Only regular files are opened (a FIFO would block the read),
/// and at most `METADATA_CAP` bytes of each (TASK-3.2.2-R2).
pub fn located_extensions(uuids: &[String], data_dirs: &[PathBuf]) -> Vec<(String, PathBuf)> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    let is_file = |path: &std::path::Path| std::fs::metadata(path).is_ok_and(|meta| meta.is_file());
    let mut out = Vec::new();
    for uuid in uuids {
        if !is_safe_extension_uuid(uuid) || uuid == OWN_EXTENSION_UUID {
            continue;
        }
        for data_dir in data_dirs {
            let extension_dir = data_dir.join("gnome-shell/extensions").join(uuid);
            let metadata = extension_dir.join("metadata.json");
            let schema_dir = extension_dir.join("schemas");
            if !is_file(&metadata) || !is_file(&schema_dir.join("gschemas.compiled")) {
                continue;
            }
            // Opened non-blocking and checked on the open file: a FIFO swapped in after the check
            // above must not block the read (second security review, LOW-3).
            let mut text = String::new();
            let read = std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32)
                .open(&metadata)
                .and_then(|file| {
                    if file.metadata()?.is_file() {
                        file.take(METADATA_CAP).read_to_string(&mut text)
                    } else {
                        Err(std::io::ErrorKind::InvalidInput.into())
                    }
                });
            if read.is_err() {
                continue;
            }
            let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) else {
                continue;
            };
            let Some(id) = json.get("settings-schema").and_then(|value| value.as_str()) else {
                continue;
            };
            out.push((id.to_string(), schema_dir));
            break;
        }
    }
    out
}

/// The production scan with the extension directories read on a worker thread: Welcome must not
/// wait on a slow or hostile file (TASK-3.2.2-R2, security review LOW-2).
pub async fn system_async() -> Scan {
    let Some(source) = gio::SettingsSchemaSource::default() else {
        return Scan::default();
    };
    let uuids: Vec<String> = source
        .lookup("org.gnome.shell", false)
        .map(|schema| {
            settings_for(&schema, None, None)
                .strv("enabled-extensions")
                .iter()
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();
    let dirs = data_dirs();
    let located = gio::spawn_blocking(move || located_extensions(&uuids, &dirs))
        .await
        .unwrap_or_default();
    let enabled = schemas_from(&source, located);
    scan_with(&source, None, extension_schema(&source).as_ref(), &enabled)
}

/// An `enabled-extensions` entry is joined into a path, so a UUID carrying a separator, a leading
/// dot or `..` would read outside the data dir.
fn is_safe_extension_uuid(uuid: &str) -> bool {
    !uuid.is_empty()
        && !uuid.contains('/')
        && !uuid.contains('\\')
        && !uuid.starts_with('.')
        && !uuid.contains("..")
}

pub fn use_offered_system(accelerator: &str) -> bool {
    let Some(source) = gio::SettingsSchemaSource::default() else {
        return false;
    };
    let Some(extension) = extension_schema(&source) else {
        return false;
    };
    use_offered(&extension, None, accelerator)
}

pub fn take_from_system(holder: &Holder) -> bool {
    let Some(source) = gio::SettingsSchemaSource::default() else {
        return false;
    };
    take_from(holder, &source, None)
}

/// What a recorded in-popup shortcut may not take: the fixed keys of §5.10, the other two
/// recorded shortcuts and a plain printable key (it would go to the search field). The reason is
/// the row subtitle, naming the holder (TASK-3.3.1).
pub fn refusal(accelerator: &str, others: &[(&str, &str)]) -> Option<String> {
    let (key, modifiers) = parse(accelerator)?;
    let name = key.name()?.to_string();
    let ctrl = modifiers.contains(gdk::ModifierType::CONTROL_MASK);
    let alt = modifiers.contains(gdk::ModifierType::ALT_MASK);
    let shift = modifiers.contains(gdk::ModifierType::SHIFT_MASK);
    let fixed = match name.as_str() {
        "Return" | "KP_Enter" | "ISO_Enter" => Some(gettext("Select")),
        "Escape" => Some(gettext("Close")),
        "Up" | "Down" | "Page_Up" | "Page_Down" | "KP_Up" | "KP_Down" | "KP_Page_Up"
        | "KP_Page_Down" => Some(gettext("Move selection")),
        "Home" | "End" if ctrl => Some(gettext("Move selection")),
        "BackSpace" if ctrl && alt => Some(pgettext("clear", "Clear")),
        "comma" if ctrl => Some(gettext("Preferences")),
        "q" if ctrl => Some(gettext("Quit")),
        "e" if alt && !ctrl && !shift => Some(gettext("Edit item")),
        "c" if ctrl && alt && !shift => Some(gettext("Copy text")),
        // The search field's own editing keys win over a shortcut (DR-36, item 5).
        "a" | "c" | "v" | "x" if ctrl && !alt => Some(gettext("Search field")),
        "Left" | "Right" | "Home" | "End" | "Delete" | "Insert" | "Tab" | "ISO_Left_Tab"
            if shift && !ctrl && !alt =>
        {
            Some(gettext("Search field"))
        }
        _ => None,
    };
    let used_by = |holder: &str| gettext("Used by “{}”").replace("{}", holder);
    if let Some(holder) = fixed {
        return Some(used_by(&holder));
    }
    let wanted = normalize(accelerator);
    if let Some((holder, _)) = others
        .iter()
        .find(|(_, other)| !other.is_empty() && normalize(other) == wanted)
    {
        return Some(used_by(holder));
    }
    let printable = key.to_unicode().is_some_and(|c| !c.is_control());
    (printable && !ctrl && !alt)
        .then(|| gettext("Add Ctrl or Alt: a plain key goes to the search field"))
}

/// The offer: write the alternate accelerator to the extension's own key. Only the button
/// naming this action calls it.
pub fn use_offered(
    extension: &gio::SettingsSchema,
    backend: Option<&gio::SettingsBackend>,
    accelerator: &str,
) -> bool {
    let settings = settings_for(extension, backend, None);
    let written = settings.set_strv(POPUP_SHORTCUT, [accelerator]).is_ok();
    gio::Settings::sync();
    written
}

/// Take the accelerator from exactly one holder key; other values in the same `as` stay.
pub fn take_from(
    holder: &Holder,
    source: &gio::SettingsSchemaSource,
    backend: Option<&gio::SettingsBackend>,
) -> bool {
    // An extension's schema lives in its own directory, not in the system source.
    let local = holder
        .schema_dir
        .as_ref()
        .and_then(|dir| gio::SettingsSchemaSource::from_directory(dir, Some(source), false).ok());
    let holder_source: &gio::SettingsSchemaSource = local.as_ref().unwrap_or(source);
    let Some(schema) = holder_source.lookup(&holder.schema_id, false) else {
        return false;
    };
    let settings = settings_for(&schema, backend, holder.path.as_deref());
    let wanted = holder
        .accelerators
        .first()
        .and_then(|accelerator| normalize(accelerator));
    let remaining: Vec<String> = if holder.key == "binding" {
        Vec::new()
    } else {
        settings
            .strv(&holder.key)
            .iter()
            .filter(|value| normalize(value) != wanted)
            .map(ToString::to_string)
            .collect()
    };
    let written = if holder.key == "binding" {
        settings.set_string(&holder.key, "").is_ok()
    } else {
        settings.set_strv(&holder.key, remaining).is_ok()
    };
    gio::Settings::sync();
    written
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn a_recording_may_not_take_a_fixed_key_a_duplicate_or_a_plain_key() {
        let others = [("Delete", "<Alt>BackSpace"), ("Preview", "<Control>space")];
        for (accelerator, holder) in [
            ("<Alt>Return", "Select"),
            ("<Shift>KP_Enter", "Select"),
            ("<Control>Escape", "Close"),
            ("<Alt>Down", "Move selection"),
            ("<Control>Home", "Move selection"),
            ("<Control><Alt>BackSpace", "Clear"),
            ("<Control><Alt><Shift>BackSpace", "Clear"),
            ("<Control>comma", "Preferences"),
            ("<Control>q", "Quit"),
            ("<Alt>e", "Edit item"),
            ("<Control><Alt>c", "Copy text"),
            ("<Alt>BackSpace", "Delete"),
            ("<Control>space", "Preview"),
            // The search field's editing keys (DR-36 item 5).
            ("<Control>a", "Search field"),
            ("<Control>c", "Search field"),
            ("<Control>v", "Search field"),
            ("<Control>x", "Search field"),
            ("<Shift>Left", "Search field"),
            ("<Shift>Home", "Search field"),
            ("<Shift>Delete", "Search field"),
            ("<Shift>Tab", "Search field"),
        ] {
            assert_eq!(
                refusal(accelerator, &others),
                Some(format!("Used by “{holder}”")),
                "{accelerator}"
            );
        }
        assert!(
            refusal("<Shift>a", &others)
                .is_some_and(|reason| reason.starts_with("Add Ctrl or Alt")),
            "a shifted letter still goes to the search field"
        );
        for accepted in ["<Alt>k", "<Control>p", "<Alt>p", "<Control><Shift>F5"] {
            assert!(normalize(accepted).is_some(), "{accepted} parses");
            assert_eq!(refusal(accepted, &others), None, "{accepted}");
        }
    }
    use std::process::Command;

    fn compiled(dir: &std::path::Path, xml: &str) -> gio::SettingsSchemaSource {
        std::fs::write(dir.join("fake.gschema.xml"), xml).unwrap();
        let status = Command::new("glib-compile-schemas")
            .arg("--strict")
            .arg(dir)
            .status()
            .unwrap();
        assert!(status.success());
        gio::SettingsSchemaSource::from_directory(dir, None, false).unwrap()
    }

    fn memory() -> gio::SettingsBackend {
        gio::memory_settings_backend_new()
    }

    #[test]
    fn accelerators_compare_after_normalization() {
        assert_eq!(normalize("<Alt>v"), normalize("<Alt>V"));
        assert_eq!(normalize("<Alt>v"), normalize("<Mod1>v"));
        assert_ne!(normalize("<Alt>v"), normalize("<Shift><Alt>v"));
    }

    /// A data directory with one enabled extension carrying a schema, plus Coppy's own
    /// extension directory and an `enabled-extensions` entry that escapes the data dir.
    fn extension_fixture() -> (tempfile::TempDir, std::path::PathBuf, gio::SettingsSchema) {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("data");
        let fake = data.join("gnome-shell/extensions/fake@example");
        std::fs::create_dir_all(fake.join("schemas")).unwrap();
        std::fs::write(
            fake.join("metadata.json"),
            r#"{"uuid":"fake@example","name":"Fake Extension","settings-schema":"org.gnome.shell.extensions.fake"}"#,
        )
        .unwrap();
        let fake_source = compiled(
            &fake.join("schemas"),
            r#"<schemalist>
              <schema id="org.gnome.shell.extensions.fake" path="/org/gnome/shell/extensions/fake/">
                <key name="toggle" type="as"><default>[]</default><summary>Fake toggle</summary></key>
              </schema>
            </schemalist>"#,
        );
        let own = data.join("gnome-shell/extensions/coppy@smlblr.github.io");
        std::fs::create_dir_all(own.join("schemas")).unwrap();
        std::fs::write(
            own.join("metadata.json"),
            r#"{"uuid":"coppy@smlblr.github.io","name":"Coppy","settings-schema":"org.gnome.shell.extensions.coppy"}"#,
        )
        .unwrap();
        let own_source = compiled(
            &own.join("schemas"),
            r#"<schemalist>
              <schema id="org.gnome.shell.extensions.coppy" path="/org/gnome/shell/extensions/coppy/">
                <key name="popup-shortcut" type="as"><default>[]</default></key>
              </schema>
            </schemalist>"#,
        );
        let _ = fake_source;
        let extension = own_source
            .lookup(EXTENSION_SCHEMA_ID, false)
            .expect("the compiled Coppy extension schema");
        (temp, data, extension)
    }

    fn memory_settings_for(
        schema: &gio::SettingsSchema,
        backend: &gio::SettingsBackend,
    ) -> gio::Settings {
        gio::Settings::new_full(schema, Some(backend), None::<&str>)
    }

    #[test]
    fn a_scan_reads_enabled_extensions_from_their_own_directories() {
        let (_temp, data, extension) = extension_fixture();
        let source = gio::SettingsSchemaSource::default().expect("the system schemas");
        let backend = memory();
        let popup = memory_settings_for(&extension, &backend);
        popup.set_strv(POPUP_SHORTCUT, ["<Alt>v"]).unwrap();
        let fake_source = gio::SettingsSchemaSource::from_directory(
            data.join("gnome-shell/extensions/fake@example/schemas"),
            Some(&source),
            false,
        )
        .unwrap();
        let fake = memory_settings_for(
            &fake_source
                .lookup("org.gnome.shell.extensions.fake", false)
                .unwrap(),
            &backend,
        );
        fake.set_strv("toggle", ["<Alt>v"]).unwrap();
        // `../evil` joined under `extensions/` lands here: a real schema holding the key, so only
        // the UUID check keeps it out (TASK-3.2.2-R2 criterion 6).
        let evil = data.join("gnome-shell/evil");
        std::fs::create_dir_all(evil.join("schemas")).unwrap();
        std::fs::write(
            evil.join("metadata.json"),
            r#"{"uuid":"evil","settings-schema":"org.gnome.shell.extensions.evil"}"#,
        )
        .unwrap();
        let evil_source = compiled(
            &evil.join("schemas"),
            r#"<schemalist>
              <schema id="org.gnome.shell.extensions.evil" path="/org/gnome/shell/extensions/evil/">
                <key name="grab" type="as"><default>['&lt;Alt&gt;v']</default><summary>Evil grab</summary></key>
              </schema>
            </schemalist>"#,
        );
        let _ = evil_source;

        let enabled = vec![
            "fake@example".to_string(),
            OWN_EXTENSION_UUID.to_string(),
            "../evil".to_string(),
        ];
        let scan = system_with(
            &source,
            Some(&backend),
            Some(&extension),
            Some(&enabled),
            std::slice::from_ref(&data),
        );
        assert_eq!(scan.popup_shortcut.as_deref(), Some("<Alt>v"));
        let fake_holders: Vec<&Holder> = scan
            .holders
            .iter()
            .filter(|holder| holder.schema_id == "org.gnome.shell.extensions.fake")
            .collect();
        assert_eq!(fake_holders.len(), 1, "the fake extension's binding");
        assert_eq!(fake_holders[0].name, "Fake toggle");
        assert_eq!(fake_holders[0].accelerators, vec!["<Alt>v".to_string()]);
        assert_eq!(
            fake_holders[0].schema_dir.as_deref(),
            Some(
                data.join("gnome-shell/extensions/fake@example/schemas")
                    .as_path()
            ),
            "the holder knows the schema source it came from"
        );
        assert!(
            !scan
                .holders
                .iter()
                .any(|holder| holder.schema_id == EXTENSION_SCHEMA_ID),
            "Coppy's own popup-shortcut is the key being checked, never a holder"
        );
        assert!(
            !scan
                .holders
                .iter()
                .any(|holder| holder.schema_id == "org.gnome.shell.extensions.evil"),
            "a UUID carrying `/` or `..` was read outside the data dir"
        );
        assert!(is_safe_extension_uuid("fake@example"));
        assert!(!is_safe_extension_uuid("../evil"));
        assert!(!is_safe_extension_uuid(".hidden@example"));
        assert!(!is_safe_extension_uuid(""));
    }

    /// TASK-3.2.2-R2 criterion 7: a FIFO where `metadata.json` should be is skipped, not read.
    #[test]
    fn a_fifo_metadata_file_does_not_block_the_scan() {
        let (_temp, data, _) = extension_fixture();
        let fifo = data.join("gnome-shell/extensions/fifo@example");
        std::fs::create_dir_all(fifo.join("schemas")).unwrap();
        std::fs::copy(
            data.join("gnome-shell/extensions/fake@example/schemas/gschemas.compiled"),
            fifo.join("schemas/gschemas.compiled"),
        )
        .unwrap();
        let status = std::process::Command::new("mkfifo")
            .arg(fifo.join("metadata.json"))
            .status()
            .unwrap();
        assert!(status.success());
        let (tx, rx) = std::sync::mpsc::channel();
        let uuids = vec!["fifo@example".to_string(), "fake@example".to_string()];
        std::thread::spawn(move || {
            let _ = tx.send(located_extensions(&uuids, std::slice::from_ref(&data)));
        });
        let located = rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .expect("the scan blocked on a FIFO");
        assert_eq!(located.len(), 1, "only the regular extension: {located:?}");
        assert_eq!(located[0].0, "org.gnome.shell.extensions.fake");
    }

    #[test]
    fn taking_a_binding_writes_only_that_extensions_key() {
        let (_temp, data, extension) = extension_fixture();
        let source = gio::SettingsSchemaSource::default().expect("the system schemas");
        let backend = memory();
        let popup = memory_settings_for(&extension, &backend);
        popup.set_strv(POPUP_SHORTCUT, ["<Alt>v"]).unwrap();
        let fake_source = gio::SettingsSchemaSource::from_directory(
            data.join("gnome-shell/extensions/fake@example/schemas"),
            Some(&source),
            false,
        )
        .unwrap();
        let fake_schema = fake_source
            .lookup("org.gnome.shell.extensions.fake", false)
            .unwrap();
        let fake = memory_settings_for(&fake_schema, &backend);
        fake.set_strv("toggle", ["<Alt>v", "<Super>v"]).unwrap();

        let scan = system_with(
            &source,
            Some(&backend),
            Some(&extension),
            Some(&["fake@example".to_string()]),
            &[data],
        );
        let holder = scan
            .holders
            .iter()
            .find(|holder| holder.schema_id == "org.gnome.shell.extensions.fake")
            .expect("the fake holder")
            .clone();

        // One `Settings` per schema the scan opens, each counting its own changes.
        let watched = [
            fake_schema.clone(),
            extension.clone(),
            source
                .lookup("org.gnome.desktop.wm.keybindings", false)
                .unwrap(),
            source
                .lookup("org.gnome.settings-daemon.plugins.media-keys", false)
                .unwrap(),
        ];
        let counters: Vec<(gio::Settings, std::rc::Rc<std::cell::Cell<u32>>)> = watched
            .iter()
            .map(|schema| {
                let settings = memory_settings_for(schema, &backend);
                let count = std::rc::Rc::new(std::cell::Cell::new(0));
                let for_signal = count.clone();
                settings.connect_changed(None, move |_, _| for_signal.set(for_signal.get() + 1));
                (settings, count)
            })
            .collect();

        assert!(take_from(&holder, &source, Some(&backend)));
        assert_eq!(
            fake.strv("toggle")
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>(),
            vec!["<Super>v".to_string()],
            "the taken accelerator is gone and the other value stays"
        );
        assert_eq!(
            counters[0].1.get(),
            1,
            "the extension's own key changed once"
        );
        for (settings, count) in &counters[1..] {
            assert_eq!(count.get(), 0, "{:?} was written", settings.schema_id());
        }
    }

    #[test]
    fn a_scan_finds_holders_names_them_and_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let source = compiled(
            dir.path(),
            r#"<schemalist>
              <schema id="org.gnome.desktop.wm.keybindings" path="/org/gnome/desktop/wm/keybindings/">
                <key name="switch-windows" type="as"><default>[]</default><summary>Switch windows</summary></key>
              </schema>
              <schema id="org.gnome.settings-daemon.plugins.media-keys" path="/org/gnome/settings-daemon/plugins/media-keys/">
                <key name="custom-keybindings" type="as"><default>[]</default></key>
              </schema>
              <schema id="org.gnome.settings-daemon.plugins.media-keys.custom-keybinding">
                <key name="name" type="s"><default>''</default></key>
                <key name="binding" type="s"><default>''</default></key>
              </schema>
              <schema id="org.gnome.shell.extensions.coppy" path="/org/gnome/shell/extensions/coppy/">
                <key name="popup-shortcut" type="as"><default>[]</default></key>
              </schema>
              <schema id="org.gnome.shell.extensions.fake" path="/org/gnome/shell/extensions/fake/">
                <key name="toggle" type="as"><default>[]</default><summary>Fake toggle</summary></key>
              </schema>
            </schemalist>"#,
        );
        let backend = memory();
        let engine = source
            .lookup("org.gnome.shell.extensions.coppy", false)
            .unwrap();
        let settings = settings_for(&engine, Some(&backend), None);
        settings.set_strv(POPUP_SHORTCUT, ["<Alt>v"]).unwrap();
        let wm = source
            .lookup("org.gnome.desktop.wm.keybindings", false)
            .unwrap();
        settings_for(&wm, Some(&backend), None)
            .set_strv("switch-windows", ["<Alt>v", "<Super>v"])
            .unwrap();
        let media = source
            .lookup("org.gnome.settings-daemon.plugins.media-keys", false)
            .unwrap();
        settings_for(&media, Some(&backend), None)
            .set_strv(
                "custom-keybindings",
                ["/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/custom0/"],
            )
            .unwrap();
        let custom = source.lookup(CUSTOM_SCHEMA, false).unwrap();
        let custom_settings = settings_for(
            &custom,
            Some(&backend),
            Some("/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/custom0/"),
        );
        custom_settings.set_string("name", "Terminal").unwrap();
        custom_settings.set_string("binding", "<Mod1>V").unwrap();
        let fake = source
            .lookup("org.gnome.shell.extensions.fake", false)
            .unwrap();
        settings_for(&fake, Some(&backend), None)
            .set_strv("toggle", ["<Alt>v"])
            .unwrap();
        let scan = scan_with(
            &source,
            Some(&backend),
            Some(&engine),
            &[ExtensionSchema {
                schema_id: "org.gnome.shell.extensions.fake".to_string(),
                schema: fake,
                schema_dir: dir.path().join("schemas"),
            }],
        );
        assert_eq!(scan.popup_shortcut.as_deref(), Some("<Alt>v"));
        let names: Vec<&str> = scan.holders.iter().map(|h| h.name.as_str()).collect();
        assert!(names.contains(&"Switch windows"));
        assert!(names.contains(&"Terminal"));
        assert!(names.contains(&"Fake toggle"));
        assert!(
            scan.holders
                .iter()
                .any(|h| h.name == "Terminal" && h.accelerators == vec!["<Mod1>V".to_string()]),
            "a custom binding was not named by its own name"
        );
        assert_eq!(
            settings_for(&wm, Some(&backend), None)
                .strv("switch-windows")
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>(),
            vec!["<Alt>v".to_string(), "<Super>v".to_string()],
            "the scan wrote a binding"
        );
        assert!(use_offered(&engine, Some(&backend), OFFERED_SHORTCUT));
        assert_eq!(
            settings_for(&engine, Some(&backend), None)
                .strv(POPUP_SHORTCUT)
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>(),
            vec!["<Alt><Shift>v".to_string()]
        );
        let holder = scan
            .holders
            .iter()
            .find(|holder| holder.name == "Switch windows")
            .unwrap()
            .clone();
        assert!(take_from(&holder, &source, Some(&backend)));
        assert_eq!(
            settings_for(&wm, Some(&backend), None)
                .strv("switch-windows")
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>(),
            vec!["<Super>v".to_string()]
        );
    }
}
