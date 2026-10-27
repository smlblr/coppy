//! StatusNotifierItem + DBusMenu on the app's existing zbus connection (TASK-3.2.4, §5.9).
//! Serving the two interfaces directly avoids a tray crate's own connection or helper thread,
//! which would undo ADR-013's idle-wake budget.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use async_channel::Sender;
use gtk4::gio;
use gtk4::gio::prelude::SettingsExt;
use linuxxy_desktop::store_worker::Snapshot;
use zbus::names::WellKnownName;
use zbus::zvariant::{OwnedValue, Str, Value};

pub const ITEM_NAME: &str = "io.github.smlblr.Linuxxy.StatusNotifierItem";
pub const ITEM_PATH: &str = "/StatusNotifierItem";
pub const MENU_PATH: &str = "/MenuBar";
const WATCHER_NAME: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuAction {
    PauseCapture,
    IgnoreNext,
    Preferences,
    Quit,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrayEvent {
    Activate(i32, i32),
    SecondaryActivate,
    Menu(MenuAction),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrayState {
    pub icon_name: String,
    pub title: String,
    pub tooltip: String,
    pub label: String,
    pub paused: bool,
    pub revision: u32,
}

#[derive(Clone)]
pub struct Tray {
    state: Arc<Mutex<TrayState>>,
    connection: zbus::Connection,
    events: Sender<TrayEvent>,
    host_available: Arc<AtomicBool>,
}

impl Tray {
    pub fn new(connection: zbus::Connection, events: Sender<TrayEvent>) -> Self {
        Self {
            state: Arc::new(Mutex::new(TrayState {
                icon_name: "io.github.smlblr.Linuxxy-panel-symbolic".to_string(),
                title: "Linuxxy — clipboard history".to_string(),
                tooltip: "Linuxxy — clipboard history".to_string(),
                label: String::new(),
                paused: false,
                revision: 1,
            })),
            connection,
            events,
            host_available: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn host_available(&self) -> bool {
        self.host_available.load(Ordering::Relaxed)
    }

    /// Serves the object before registering it with the watcher (the zbus object-server trap).
    /// No watcher owner or no registered host means no item at all (§15 item 13).
    pub async fn serve(&self) {
        let Ok(proxy) =
            zbus::Proxy::new(&self.connection, WATCHER_NAME, WATCHER_PATH, WATCHER_NAME).await
        else {
            return;
        };
        let Ok(host) = proxy
            .get_property::<bool>("IsStatusNotifierHostRegistered")
            .await
        else {
            return;
        };
        if !host {
            return;
        }
        self.host_available.store(true, Ordering::Relaxed);
        let item = TrayItem {
            state: self.state.clone(),
            events: self.events.clone(),
        };
        let menu = TrayMenu {
            state: self.state.clone(),
            events: self.events.clone(),
        };
        if self
            .connection
            .object_server()
            .at(ITEM_PATH, item)
            .await
            .is_err()
        {
            return;
        }
        if self
            .connection
            .object_server()
            .at(MENU_PATH, menu)
            .await
            .is_err()
        {
            return;
        }
        if self
            .connection
            .request_name(WellKnownName::try_from(ITEM_NAME).unwrap_or_else(|_| unreachable!()))
            .await
            .is_err()
        {
            return;
        }
        let _ = self
            .connection
            .call_method(
                Some(WATCHER_NAME),
                WATCHER_PATH,
                Some(WATCHER_NAME),
                "RegisterStatusNotifierItem",
                &(ITEM_NAME),
            )
            .await;
    }

    pub async fn stop(&self) {
        self.host_available.store(false, Ordering::Relaxed);
        let _ = self
            .connection
            .object_server()
            .remove::<TrayItem, _>(ITEM_PATH)
            .await;
        let _ = self
            .connection
            .object_server()
            .remove::<TrayMenu, _>(MENU_PATH)
            .await;
        let _ = self
            .connection
            .release_name(WellKnownName::try_from(ITEM_NAME).unwrap_or_else(|_| unreachable!()))
            .await;
    }

    pub fn update(&self, settings: &gio::Settings, snapshot: Option<&Snapshot>, paused: bool) {
        let icon = icon_name(settings.string("menu-icon").as_str(), paused);
        let title = if paused {
            "Linuxxy — clipboard history — paused".to_string()
        } else {
            "Linuxxy — clipboard history".to_string()
        };
        let label = if settings.boolean("show-recent-copy-in-panel") {
            snapshot
                .and_then(|snapshot| snapshot.rows.iter().find(|row| row.pin.is_none()))
                .map(|row| panel_label(&row.title))
                .unwrap_or_default()
        } else {
            String::new()
        };
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let changed_icon = state.icon_name != icon || state.paused != paused;
        let changed_title = state.title != title || state.label != label;
        state.icon_name = icon.to_string();
        state.title = title.clone();
        state.tooltip = title;
        state.label = label;
        state.paused = paused;
        if changed_icon {
            state.revision += 1;
        }
        if changed_title {
            state.revision += 1;
        }
        drop(state);
        let connection = self.connection.clone();
        gtk4::glib::MainContext::ref_thread_default().spawn_local(async move {
            for signal in ["NewIcon", "NewTitle", "NewToolTip"] {
                let _ = connection
                    .emit_signal(
                        None::<&str>,
                        ITEM_PATH,
                        "org.kde.StatusNotifierItem",
                        signal,
                        &(),
                    )
                    .await;
            }
        });
    }
}

pub fn icon_name(menu_icon: &str, paused: bool) -> &'static str {
    match (menu_icon, paused) {
        ("clipboard", false) => "edit-paste-symbolic",
        ("clipboard", true) => "io.github.smlblr.Linuxxy-panel-edit-paste-paused-symbolic",
        ("scissors", false) => "edit-cut-symbolic",
        ("scissors", true) => "io.github.smlblr.Linuxxy-panel-edit-cut-paused-symbolic",
        ("paperclip", false) => "mail-attachment-symbolic",
        ("paperclip", true) => "io.github.smlblr.Linuxxy-panel-mail-attachment-paused-symbolic",
        (_, false) => "io.github.smlblr.Linuxxy-panel-symbolic",
        (_, true) => "io.github.smlblr.Linuxxy-panel-linuxxy-paused-symbolic",
    }
}

pub fn icon_theme_path() -> String {
    let installed = std::env::var_os("LINUXXY_ICON_DIR")
        .map(PathBuf::from)
        .filter(|path| path.is_dir());
    installed
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("data/icons/hicolor/symbolic/apps")
        })
        .display()
        .to_string()
}

pub fn panel_label(title: &str) -> String {
    title
        .chars()
        .take(100)
        .collect::<String>()
        .trim()
        .replace(['\n', '\r', '\t'], " ")
        .chars()
        .take(20)
        .collect()
}

fn state_properties(state: &TrayState) -> HashMap<String, OwnedValue> {
    let mut props = HashMap::new();
    props.insert(
        "label".to_string(),
        OwnedValue::from(Str::from(state.label.clone())),
    );
    props.insert(
        "title".to_string(),
        OwnedValue::from(Str::from(state.title.clone())),
    );
    props.insert(
        "icon-name".to_string(),
        OwnedValue::from(Str::from(state.icon_name.clone())),
    );
    props
}

fn menu_item(
    id: i32,
    label: &str,
    item_type: &str,
    enabled: bool,
    toggle_state: Option<i32>,
) -> MenuNode {
    let mut props = HashMap::new();
    if !label.is_empty() {
        props.insert(
            "label".to_string(),
            OwnedValue::from(Str::from(label.to_string())),
        );
    }
    props.insert("visible".to_string(), OwnedValue::from(true));
    props.insert("enabled".to_string(), OwnedValue::from(enabled));
    props.insert(
        "type".to_string(),
        OwnedValue::from(Str::from(item_type.to_string())),
    );
    if let Some(toggle) = toggle_state {
        props.insert(
            "toggle-type".to_string(),
            OwnedValue::from(Str::from("checkmark")),
        );
        props.insert("toggle-state".to_string(), OwnedValue::from(toggle));
    }
    (id, props, Vec::new())
}

type MenuNode = (i32, HashMap<String, OwnedValue>, Vec<OwnedValue>);

fn menu_layout(state: &TrayState, parent: i32) -> MenuNode {
    let pause = if state.paused { 1 } else { 0 };
    let children = vec![
        menu_item(1, "Pause capture", "checkmark", true, Some(pause)),
        menu_item(2, "Ignore next copy", "normal", true, None),
        menu_item(3, "", "separator", false, None),
        menu_item(4, "Preferences…", "normal", true, None),
        menu_item(5, "Quit", "normal", true, None),
    ];
    if parent == 0 {
        let mut props = HashMap::new();
        props.insert(
            "children-display".to_string(),
            OwnedValue::from(Str::from("submenu")),
        );
        let children = children
            .into_iter()
            .filter_map(|child| OwnedValue::try_from(Value::from(child)).ok())
            .collect();
        (0, props, children)
    } else {
        children
            .into_iter()
            .find(|(id, _, _)| *id == parent)
            .unwrap_or((parent, HashMap::new(), Vec::new()))
    }
}

struct TrayItem {
    state: Arc<Mutex<TrayState>>,
    events: Sender<TrayEvent>,
}

#[zbus::interface(name = "org.kde.StatusNotifierItem")]
impl TrayItem {
    #[zbus(property)]
    fn category(&self) -> String {
        "ApplicationStatus".to_string()
    }

    #[zbus(property)]
    fn id(&self) -> String {
        "linuxxy".to_string()
    }

    #[zbus(property)]
    fn title(&self) -> String {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .title
            .clone()
    }

    #[zbus(property)]
    fn status(&self) -> String {
        "Active".to_string()
    }

    #[zbus(property)]
    fn icon_name(&self) -> String {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .icon_name
            .clone()
    }

    #[zbus(property)]
    fn icon_theme_path(&self) -> String {
        icon_theme_path()
    }

    #[zbus(property)]
    fn menu(&self) -> zbus::zvariant::OwnedObjectPath {
        zbus::zvariant::OwnedObjectPath::from(
            zbus::zvariant::ObjectPath::try_from(MENU_PATH).unwrap_or_else(|_| unreachable!()),
        )
    }

    #[zbus(property)]
    fn item_is_menu(&self) -> bool {
        false
    }

    fn activate(&self, x: i32, y: i32) {
        let _ = self.events.try_send(TrayEvent::Activate(x, y));
    }

    fn secondary_activate(&self, _x: i32, _y: i32) {
        let _ = self.events.try_send(TrayEvent::SecondaryActivate);
    }

    fn context_menu(&self, _x: i32, _y: i32) {}
}

struct TrayMenu {
    state: Arc<Mutex<TrayState>>,
    events: Sender<TrayEvent>,
}

#[zbus::interface(name = "com.canonical.dbusmenu")]
impl TrayMenu {
    #[zbus(property)]
    fn version(&self) -> u32 {
        1
    }

    #[zbus(property)]
    fn text_direction(&self) -> String {
        "ltr".to_string()
    }

    #[zbus(property)]
    fn status(&self) -> String {
        "normal".to_string()
    }

    fn get_layout(
        &self,
        parent_id: i32,
        _recursion_depth: i32,
        _property_names: Vec<String>,
    ) -> (u32, MenuNode) {
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (state.revision, menu_layout(&state, parent_id))
    }

    fn get_group_properties(
        &self,
        ids: Vec<i32>,
        _property_names: Vec<String>,
    ) -> Vec<(i32, HashMap<String, OwnedValue>)> {
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if ids.is_empty() {
            let mut props = state_properties(&state);
            props.insert("toggle-state".to_string(), OwnedValue::from(0i32));
            return vec![(0, props)];
        }
        let mut rows = Vec::new();
        for id in ids {
            let mut props = HashMap::new();
            if id == 1 {
                props.insert(
                    "toggle-state".to_string(),
                    OwnedValue::from(if state.paused { 1i32 } else { 0i32 }),
                );
            }
            rows.push((id, props));
        }
        rows
    }

    fn event(&self, id: i32, event_id: String, _data: OwnedValue, _timestamp: u32) {
        if event_id != "clicked" {
            return;
        }
        let action = match id {
            1 => Some(MenuAction::PauseCapture),
            2 => Some(MenuAction::IgnoreNext),
            4 => Some(MenuAction::Preferences),
            5 => Some(MenuAction::Quit),
            _ => None,
        };
        if let Some(action) = action {
            let _ = self.events.try_send(TrayEvent::Menu(action));
        }
    }

    fn about_to_show(&self, _id: i32) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_panel_label_cuts_and_normalises_the_unpinned_title() {
        let title = format!("  line one\nline two {}", "x".repeat(120));
        let label = panel_label(&title);
        assert_eq!(label.chars().count(), 20);
        assert!(!label.contains('\n'));
        assert!(!label.starts_with(' '));
    }

    #[test]
    fn every_menu_icon_has_a_paused_variant() {
        for icon in ["linuxxy", "clipboard", "scissors", "paperclip"] {
            assert!(icon_name(icon, true).contains("paused"));
            assert!(!icon_name(icon, false).contains("paused"));
        }
    }
}
