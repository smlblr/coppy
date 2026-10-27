//! The popup shortcut and its holders (TASK-3.2.2, §15 item 8, §16.4 item 3).
//!
//! Discovery is read-only: a scan never writes a keybinding. The two writes exist behind the
//! buttons that name them — "Use Alt+Shift+V" and "Take it from <holder>".

use std::path::PathBuf;

use gtk4::gdk;
use gtk4::gio;
use gtk4::gio::prelude::{SettingsExt, SettingsExtManual};
use gtk4::glib::translate::IntoGlib;

pub const EXTENSION_SCHEMA_ID: &str = "org.gnome.shell.extensions.linuxxy";
pub const POPUP_SHORTCUT: &str = "popup-shortcut";
pub const OFFERED_SHORTCUT: &str = "<Alt><Shift>v";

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
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Scan {
    pub popup_shortcut: Option<String>,
    pub holders: Vec<Holder>,
}

pub fn normalize(accelerator: &str) -> Option<(i32, u32)> {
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
    let key = gdk::Key::from_name(rest)?;
    Some((key.to_lower().into_glib() as i32, modifiers.bits()))
}

/// Reads the popup shortcut and every holder of the same normalized accelerator. `backend` is
/// `None` in production and a memory backend in tests; no signal is emitted because nothing is
/// written.
pub fn scan_with(
    source: &gio::SettingsSchemaSource,
    backend: Option<&gio::SettingsBackend>,
    extension: Option<&gio::SettingsSchema>,
    enabled_extension_schemas: &[(&str, gio::SettingsSchema)],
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
        collect_schema(&settings, schema_id, None, wanted, &mut holders);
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
                        });
                    }
                }
            }
        }
    }
    for (label, schema) in enabled_extension_schemas {
        let settings = settings_for(schema, backend, None);
        collect_schema(&settings, label, None, wanted, &mut holders);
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
            });
            break;
        }
    }
}

fn parse_one(value: &str) -> Option<String> {
    normalize(value).map(|_| value.to_string())
}

/// Production scan: the system schema source and the installed/development extension schema.
/// A missing extension schema leaves `popup_shortcut` `None`, which makes the row say the
/// extension is needed rather than inventing a binding.
pub fn system() -> Scan {
    let Some(source) = gio::SettingsSchemaSource::default() else {
        return Scan::default();
    };
    let extension = extension_schema(&source);
    let enabled = enabled_extension_schemas(&source);
    scan_with(
        &source,
        None,
        extension.as_ref(),
        &enabled
            .iter()
            .map(|(id, schema)| (id.as_str(), schema.clone()))
            .collect::<Vec<_>>(),
    )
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
        dirs.push(PathBuf::from(root).join("../../gnome-extension/linuxxy@smlblr.github.io"));
    }
    dirs.into_iter()
        .map(|dir| dir.join("gnome-shell/extensions/linuxxy@smlblr.github.io/schemas"))
        .chain(std::env::var("CARGO_MANIFEST_DIR").ok().map(|root| {
            PathBuf::from(root).join("../../gnome-extension/linuxxy@smlblr.github.io/schemas")
        }))
        .collect()
}

fn enabled_extension_schemas(
    source: &gio::SettingsSchemaSource,
) -> Vec<(String, gio::SettingsSchema)> {
    let Some(schema) = source.lookup("org.gnome.shell", false) else {
        return Vec::new();
    };
    let settings = settings_for(&schema, None, None);
    let mut out = Vec::new();
    for uuid in settings.strv("enabled-extensions") {
        for schemas in extension_schema_dirs() {
            let Some(extension_dir) = schemas.parent() else {
                continue;
            };
            let metadata = extension_dir.join(&uuid).join("metadata.json");
            let Ok(text) = std::fs::read_to_string(&metadata) else {
                continue;
            };
            let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) else {
                continue;
            };
            let Some(id) = json.get("settings-schema").and_then(|v| v.as_str()) else {
                continue;
            };
            let Some(parent) = metadata.parent() else {
                continue;
            };
            let schema_dir = parent.join("schemas");
            if let Ok(local) =
                gio::SettingsSchemaSource::from_directory(&schema_dir, Some(source), false)
            {
                if let Some(schema) = local.lookup(id, false) {
                    out.push((uuid.to_string(), schema));
                }
            }
        }
    }
    out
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
    let Some(schema) = source.lookup(&holder.schema_id, false) else {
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
              <schema id="org.gnome.shell.extensions.linuxxy" path="/org/gnome/shell/extensions/linuxxy/">
                <key name="popup-shortcut" type="as"><default>[]</default></key>
              </schema>
              <schema id="org.gnome.shell.extensions.fake" path="/org/gnome/shell/extensions/fake/">
                <key name="toggle" type="as"><default>[]</default><summary>Fake toggle</summary></key>
              </schema>
            </schemalist>"#,
        );
        let backend = memory();
        let engine = source
            .lookup("org.gnome.shell.extensions.linuxxy", false)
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
            &[("Fake Extension", fake)],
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
