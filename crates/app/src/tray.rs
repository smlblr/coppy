//! StatusNotifierItem + DBusMenu on the app's existing zbus connection (TASK-3.2.4, §5.9).
//! Serving the two interfaces directly avoids a tray crate's own connection or helper thread,
//! which would undo ADR-013's idle-wake budget.
//!
//! TASK-3.2.4-R1: Ubuntu's host reads the menu with `GetLayout` + `GetGroupProperties(ids, [])`,
//! the recent-copy label from `XAyatanaLabel`, and drives the item only from the
//! `org.kde.StatusNotifierWatcher` owner (ADR-018).

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use async_channel::Sender;
use coppy_desktop::gnome::popup::PanelIconState;
use coppy_desktop::store_worker::Snapshot;
use futures_lite::StreamExt;
use gtk4::gio;
use gtk4::gio::prelude::SettingsExt;
use zbus::message::Header;
use zbus::names::{UniqueName, WellKnownName};
use zbus::zvariant::{OwnedValue, Str, Value};

/// One name per process and item, as the SNI convention has it: Ubuntu's host keys items by
/// name and drops a vanished owner's item 500 ms later, so a fixed name restarted inside that
/// window was folded into the dying item (TASK-3.2.4-R2).
pub fn item_name() -> String {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
    let name = format!(
        "org.kde.StatusNotifierItem-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    #[cfg(test)]
    {
        *LAST_ITEM
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = name.clone();
    }
    name
}

/// The newest item's name, for tests that address the item over the bus.
#[cfg(test)]
pub fn last_item_name() -> String {
    LAST_ITEM
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

#[cfg(test)]
static LAST_ITEM: Mutex<String> = Mutex::new(String::new());
pub const ITEM_PATH: &str = "/StatusNotifierItem";
pub const MENU_PATH: &str = "/MenuBar";
pub const WATCHER_NAME: &str = "org.kde.StatusNotifierWatcher";
const REREGISTER_INTERVAL: std::time::Duration = std::time::Duration::from_secs(1);
const WATCHER_PATH: &str = "/StatusNotifierWatcher";

/// Item ids stay fixed for the life of the item: a host keeps them across `LayoutUpdated`, so
/// renumbering them would make a stale host act on the wrong row. *Open Coppy* (C-046) arrived
/// after the other four and so takes the next free ids (TASK-3.2.4-R1).
pub const ID_PAUSE: i32 = 1;
pub const ID_IGNORE_NEXT: i32 = 2;
pub const ID_SEPARATOR: i32 = 3;
pub const ID_PREFERENCES: i32 = 4;
pub const ID_QUIT: i32 = 5;
pub const ID_OPEN: i32 = 6;
pub const ID_OPEN_SEPARATOR: i32 = 7;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuAction {
    /// Carries whether the host may hand over a paste target: gnome-shell or Plasma's panel (ADR-018).
    Open(bool),
    PauseCapture,
    IgnoreNext,
    Preferences,
    Quit,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrayEvent {
    /// Carries the same as `MenuAction::Open`.
    Activate(i32, i32, bool),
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
    /// "Ignore next copy" is pending: a pause that lifts itself, shown on its own row.
    pub ignore_next: bool,
    pub revision: u32,
}

#[derive(Clone)]
pub struct Tray {
    state: Arc<Mutex<TrayState>>,
    connection: zbus::Connection,
    events: Sender<TrayEvent>,
    host_available: Arc<AtomicBool>,
    /// A registration is under way: the start-up refresh and `serve` both reach `register` within
    /// microseconds, and the watcher saw the item twice (TASK-3.2.4-R5).
    registering: Arc<AtomicBool>,
    host_owner: Arc<Mutex<Option<UniqueName<'static>>>>,
    /// The session is Plasma's: its panel is the host, whoever owns the watcher.
    plasma: bool,
    bridge_owner: Arc<Mutex<Option<UniqueName<'static>>>>,
    item_name: Arc<str>,
    /// `show-in-panel` is on: a watcher that appears later is registered with.
    enabled: Arc<AtomicBool>,
    objects_served: Arc<AtomicBool>,
    /// The extension draws the panel button (TASK-3.2.4-R3): the item stays off the bus so the
    /// host shows no second icon. Set only after the bridge accepted `SetPanelIcon`.
    suppressed: Arc<AtomicBool>,
    /// Suppressed only while the bridge is awaited, not because it took the button.
    held: Arc<AtomicBool>,
    panel_sink: Rc<RefCell<Option<PanelSink>>>,
    last_panel: Rc<RefCell<Option<PanelIconState>>>,
}

/// Hands the panel button's state to the bridge (set while the GNOME bridge is Ok).
pub type PanelSink = Rc<dyn Fn(PanelIconState)>;

/// The panel menu's rows in order — Open, Pause, Ignore next, Preferences, Quit — for the
/// dbusmenu and for the extension's button alike.
pub fn menu_labels() -> [String; 5] {
    [
        gettextrs::gettext("Open Coppy"),
        gettextrs::gettext("Pause capture"),
        gettextrs::gettext("Ignore next copy"),
        gettextrs::gettext("Preferences…"),
        gettextrs::gettext("Quit"),
    ]
}

impl Tray {
    pub fn new(connection: zbus::Connection, events: Sender<TrayEvent>) -> Self {
        let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
        let plasma = cfg!(feature = "kde") && coppy_desktop::desktop::is_kde(&desktop);
        Self::for_host(connection, events, plasma)
    }

    pub(crate) fn for_host(
        connection: zbus::Connection,
        events: Sender<TrayEvent>,
        plasma: bool,
    ) -> Self {
        let tray = Self {
            state: Arc::new(Mutex::new(TrayState {
                icon_name: "io.github.smlblr.Coppy-panel-symbolic".to_string(),
                title: gettextrs::gettext("Coppy — clipboard history"),
                tooltip: gettextrs::gettext("Coppy — clipboard history"),
                label: String::new(),
                paused: false,
                ignore_next: false,
                revision: 1,
            })),
            connection,
            events,
            host_available: Arc::new(AtomicBool::new(false)),
            registering: Arc::new(AtomicBool::new(false)),
            host_owner: Arc::new(Mutex::new(None)),
            plasma,
            bridge_owner: Arc::new(Mutex::new(None)),
            item_name: item_name().into(),
            enabled: Arc::new(AtomicBool::new(false)),
            objects_served: Arc::new(AtomicBool::new(false)),
            suppressed: Arc::new(AtomicBool::new(false)),
            held: Arc::new(AtomicBool::new(false)),
            panel_sink: Rc::new(RefCell::new(None)),
            last_panel: Rc::new(RefCell::new(None)),
        };
        tray.watch_watcher();
        tray
    }

    pub fn host_available(&self) -> bool {
        self.host_available.load(Ordering::Relaxed)
    }

    /// Some panel icon can show: a tray host holds the item, or the bridge draws the button
    /// instead of it (ADR-021). Preferences dims *Show panel icon* when neither is true.
    pub fn panel_available(&self) -> bool {
        self.host_available() || self.suppressed.load(Ordering::Relaxed)
    }

    /// The GnomeBridge1 owner (gnome-shell): only a host on that same connection may hand the
    /// popup a paste target (ADR-018 as amended 2026-10-28).
    pub fn set_bridge_owner(&self, owner: Option<UniqueName<'static>>) {
        *self
            .bridge_owner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = owner;
    }

    /// A watcher that appears after the app started registers the item (H1: a fast restart lost
    /// the icon because `serve` checked the watcher once and never again). A raw match rule, not a
    /// `zbus::Proxy` subscription: the proxy's own owner tracking wakes the connection thread and
    /// the idle measurement saw it (4 ticks a minute, `TASK-3.2.4-R1`).
    fn watch_watcher(&self) {
        self.watch_unregistered();
        let tray = self.clone();
        gtk4::glib::MainContext::ref_thread_default().spawn_local(async move {
            let Ok(rule) = zbus::MatchRule::builder()
                .msg_type(zbus::message::Type::Signal)
                .sender("org.freedesktop.DBus")
                .and_then(|rule| rule.member("NameOwnerChanged"))
                .and_then(|rule| rule.arg(0, WATCHER_NAME))
            else {
                return;
            };
            let Ok(mut stream) =
                zbus::MessageStream::for_match_rule(rule.build(), &tray.connection, None).await
            else {
                return;
            };
            // Whatever the bus already shows counts before the first signal arrives.
            tray.refresh_watcher().await;
            while let Some(message) = stream.next().await {
                if message.is_ok() {
                    tray.refresh_watcher().await;
                }
            }
        });
    }

    /// The host can drop the item while both stay up; registering again brings it back.
    fn watch_unregistered(&self) {
        let tray = self.clone();
        gtk4::glib::MainContext::ref_thread_default().spawn_local(async move {
            let Ok(rule) = zbus::MatchRule::builder()
                .msg_type(zbus::message::Type::Signal)
                .sender(WATCHER_NAME)
                .and_then(|rule| rule.interface(WATCHER_NAME))
                .and_then(|rule| rule.member("StatusNotifierItemUnregistered"))
            else {
                return;
            };
            let Ok(mut stream) =
                zbus::MessageStream::for_match_rule(rule.build(), &tray.connection, None).await
            else {
                return;
            };
            // Only the watcher's owner speaks for the host, and at most once a second: a host that
            // drops every registration, or a forged signal, must not spin (second review, M2).
            let mut last: Option<std::time::Instant> = None;
            while let Some(message) = stream.next().await {
                let Ok(message) = message else {
                    continue;
                };
                let owner = tray
                    .host_owner
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone();
                let header = message.header();
                if owner.is_none()
                    || header.sender().map(UniqueName::as_str)
                        != owner.as_ref().map(UniqueName::as_str)
                {
                    continue;
                }
                let Ok((service,)) = message.body().deserialize::<(String,)>() else {
                    continue;
                };
                let ours = service == *tray.item_name
                    || service.starts_with(&format!("{}/", tray.item_name));
                if !ours
                    || !tray.enabled.load(Ordering::Relaxed)
                    || tray.suppressed.load(Ordering::Relaxed)
                {
                    continue;
                }
                if let Some(at) = last {
                    let wait = REREGISTER_INTERVAL.saturating_sub(at.elapsed());
                    if !wait.is_zero() {
                        gtk4::glib::timeout_future(wait).await;
                    }
                }
                last = Some(std::time::Instant::now());
                tray.host_available.store(false, Ordering::Relaxed);
                tray.register().await;
            }
        });
    }

    async fn refresh_watcher(&self) {
        let owner = owner_of(&self.connection, WATCHER_NAME).await;
        *self
            .host_owner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = owner.clone();
        if owner.is_none() {
            self.host_available.store(false, Ordering::Relaxed);
            return;
        }
        if self.enabled.load(Ordering::Relaxed) && !self.suppressed.load(Ordering::Relaxed) {
            self.register().await;
        }
    }

    /// Serves the object before registering it with the watcher (the zbus object-server trap).
    /// No watcher owner or no registered host means no item at all (§15 item 13).
    pub async fn serve(&self) {
        self.enabled.store(true, Ordering::Relaxed);
        self.push_panel();
        if self.suppressed.load(Ordering::Relaxed) {
            return;
        }
        self.serve_objects().await;
        self.refresh_watcher().await;
    }

    /// The extension's button replaces the item while the bridge draws it, and the item returns
    /// when it stops (TASK-3.2.4-R3); only a change does anything.
    pub async fn use_bridge_button(&self, on: bool) {
        self.held.store(false, Ordering::Relaxed);
        if self.suppressed.swap(on, Ordering::Relaxed) == on {
            return;
        }
        if on {
            self.release().await;
        } else if self.enabled.load(Ordering::Relaxed) {
            self.serve_objects().await;
            self.refresh_watcher().await;
        }
    }

    /// On GNOME the item waits for the bridge, which draws the button itself: registered at once,
    /// it showed beside the bridge's button for a moment at login (C-077).
    pub fn hold_for_bridge(&self) {
        self.held.store(true, Ordering::Relaxed);
        self.suppressed.store(true, Ordering::Relaxed);
    }

    /// No bridge took the button while the item was held: it registers as without one.
    pub async fn end_hold(&self) {
        if self.held.load(Ordering::Relaxed) {
            self.use_bridge_button(false).await;
        }
    }

    /// `None` stops the pushes (the bridge went away); `Some` pushes the current state at once.
    pub fn set_panel_sink(&self, sink: Option<PanelSink>) {
        *self.last_panel.borrow_mut() = None;
        *self.panel_sink.borrow_mut() = sink;
        self.push_panel();
    }

    fn push_panel(&self) {
        let Some(sink) = self.panel_sink.borrow().clone() else {
            return;
        };
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let panel = PanelIconState {
            visible: self.enabled.load(Ordering::Relaxed),
            icon: state.icon_name,
            paused: state.paused && !state.ignore_next,
            ignore_next: state.ignore_next,
            // The extension refuses control characters; a clipboard title can hold them.
            label: state.label.chars().filter(|c| !c.is_control()).collect(),
            menu: menu_labels(),
        };
        if self.last_panel.borrow().as_ref() == Some(&panel) {
            return;
        }
        *self.last_panel.borrow_mut() = Some(panel.clone());
        sink(panel);
    }

    async fn serve_objects(&self) {
        if self.objects_served.load(Ordering::Relaxed) {
            return;
        }
        let host = HostCheck {
            host_owner: self.host_owner.clone(),
            bridge_owner: self.bridge_owner.clone(),
            plasma: self.plasma,
        };
        let item = TrayItem {
            state: self.state.clone(),
            events: self.events.clone(),
            host: host.clone(),
        };
        let menu = TrayMenu {
            state: self.state.clone(),
            events: self.events.clone(),
            host: host.clone(),
        };
        let server = self.connection.object_server();
        if server.at(ITEM_PATH, item).await.is_err() {
            return;
        }
        if server.at(MENU_PATH, menu).await.is_err() {
            return;
        }
        self.objects_served.store(true, Ordering::Relaxed);
    }

    async fn register(&self) {
        if self.registering.swap(true, Ordering::AcqRel) {
            return;
        }
        self.register_once().await;
        self.registering.store(false, Ordering::Release);
    }

    async fn register_once(&self) {
        // A plain `Properties.Get`, not a `zbus::Proxy`: the proxy's property cache registers a
        // `PropertiesChanged` match first, and a tray registration must not depend on that path.
        let answer = self
            .connection
            .call_method(
                Some(WATCHER_NAME),
                WATCHER_PATH,
                Some("org.freedesktop.DBus.Properties"),
                "Get",
                &(WATCHER_NAME, "IsStatusNotifierHostRegistered"),
            )
            .await;
        let host = answer.ok().and_then(|reply| {
            let (value,): (zbus::zvariant::OwnedValue,) = reply.body().deserialize().ok()?;
            bool::try_from(value).ok()
        });
        if host != Some(true) {
            self.host_available.store(false, Ordering::Relaxed);
            return;
        }
        let Ok(name) = WellKnownName::try_from(&*self.item_name) else {
            return;
        };
        // A queued request is no ownership; AlreadyOwner on a re-registration is.
        let owned = self
            .connection
            .request_name_with_flags(name, zbus::fdo::RequestNameFlags::DoNotQueue.into())
            .await;
        if !matches!(
            owned,
            Ok(zbus::fdo::RequestNameReply::PrimaryOwner
                | zbus::fdo::RequestNameReply::AlreadyOwner)
        ) {
            self.host_available.store(false, Ordering::Relaxed);
            return;
        }
        let registered = self
            .connection
            .call_method(
                Some(WATCHER_NAME),
                WATCHER_PATH,
                Some(WATCHER_NAME),
                "RegisterStatusNotifierItem",
                &(&*self.item_name),
            )
            .await
            .is_ok();
        self.host_available.store(registered, Ordering::Relaxed);
    }

    pub async fn stop(&self) {
        self.enabled.store(false, Ordering::Relaxed);
        self.release().await;
        self.push_panel();
    }

    /// Off the bus: the item's objects, its name and the host's view of it.
    async fn release(&self) {
        self.host_available.store(false, Ordering::Relaxed);
        *self
            .host_owner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        let server = self.connection.object_server();
        let _ = server.remove::<TrayItem, _>(ITEM_PATH).await;
        let _ = server.remove::<TrayMenu, _>(MENU_PATH).await;
        self.objects_served.store(false, Ordering::Relaxed);
        if let Ok(name) = WellKnownName::try_from(&*self.item_name) {
            let _ = self.connection.release_name(name).await;
        }
    }

    pub fn update(&self, settings: &gio::Settings, snapshot: Option<&Snapshot>, paused: bool) {
        let icon = icon_name(settings.string("menu-icon").as_str(), paused);
        let title = if paused {
            gettextrs::gettext("Coppy — clipboard history — paused")
        } else {
            gettextrs::gettext("Coppy — clipboard history")
        };
        let label = if settings.boolean("show-recent-copy-in-panel") {
            snapshot
                .and_then(|snapshot| snapshot.rows.iter().find(|row| row.pin.is_none()))
                .map(|row| panel_label(&row.title))
                .unwrap_or_default()
        } else {
            String::new()
        };
        let ignore_next =
            settings.boolean("ignore-only-next-event") && settings.boolean("ignore-events");
        let (changed_icon, changed_title, changed_label, changed_pause, revision) = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let changed_icon = state.icon_name != icon;
            let changed_title = state.title != title;
            let changed_label = state.label != label;
            let changed_pause = state.paused != paused || state.ignore_next != ignore_next;
            state.icon_name = icon.to_string();
            state.title = title.clone();
            state.tooltip = title;
            state.label = label;
            state.paused = paused;
            state.ignore_next = ignore_next;
            if changed_pause {
                state.revision += 1;
            }
            (
                changed_icon,
                changed_title,
                changed_label,
                changed_pause,
                state.revision,
            )
        };
        self.push_panel();
        if !self.host_available.load(Ordering::Relaxed) {
            return;
        }
        let connection = self.connection.clone();
        // Emitted from the main context: the state is read on the GTK thread and one task per
        // update keeps the order of the signals (a paused icon never outruns its NewIcon).
        gtk4::glib::MainContext::ref_thread_default().spawn_local(async move {
            if changed_icon {
                let _ = connection
                    .emit_signal(
                        None::<&str>,
                        ITEM_PATH,
                        "org.kde.StatusNotifierItem",
                        "NewIcon",
                        &(),
                    )
                    .await;
            }
            if changed_title {
                // No `NewToolTip` without the `ToolTip` property, and no `NewTitle` the host
                // did not ask for: only a changed value is announced.
                let _ = connection
                    .emit_signal(
                        None::<&str>,
                        ITEM_PATH,
                        "org.kde.StatusNotifierItem",
                        "NewTitle",
                        &(),
                    )
                    .await;
                let _ = connection
                    .emit_signal(
                        None::<&str>,
                        ITEM_PATH,
                        "org.kde.StatusNotifierItem",
                        "NewToolTip",
                        &(),
                    )
                    .await;
            }
            if changed_label {
                for member in ["NewLabel", "XAyatanaNewLabel"] {
                    let _ = connection
                        .emit_signal(
                            None::<&str>,
                            ITEM_PATH,
                            "org.kde.StatusNotifierItem",
                            member,
                            &(),
                        )
                        .await;
                }
            }
            if changed_pause {
                let _ = connection
                    .emit_signal(
                        None::<&str>,
                        MENU_PATH,
                        "com.canonical.dbusmenu",
                        "LayoutUpdated",
                        &(revision, 0i32),
                    )
                    .await;
                let updated: Vec<(i32, HashMap<String, OwnedValue>)> = vec![
                    (ID_PAUSE, pause_properties(paused && !ignore_next)),
                    (ID_IGNORE_NEXT, pause_properties(ignore_next)),
                ];
                let removed: Vec<(i32, Vec<String>)> = Vec::new();
                let _ = connection
                    .emit_signal(
                        None::<&str>,
                        MENU_PATH,
                        "com.canonical.dbusmenu",
                        "ItemsPropertiesUpdated",
                        &(updated, removed),
                    )
                    .await;
            }
        });
    }
}

pub fn icon_name(menu_icon: &str, paused: bool) -> &'static str {
    match (menu_icon, paused) {
        ("clipboard", false) => "edit-paste-symbolic",
        ("clipboard", true) => "io.github.smlblr.Coppy-panel-edit-paste-paused-symbolic",
        ("scissors", false) => "edit-cut-symbolic",
        ("scissors", true) => "io.github.smlblr.Coppy-panel-edit-cut-paused-symbolic",
        ("paperclip", false) => "mail-attachment-symbolic",
        ("paperclip", true) => "io.github.smlblr.Coppy-panel-mail-attachment-paused-symbolic",
        (_, false) => "io.github.smlblr.Coppy-panel-symbolic",
        (_, true) => "io.github.smlblr.Coppy-panel-coppy-paused-symbolic",
    }
}

/// Where the package installs the panel glyphs (MILESTONE-4-PLAN §4).
#[cfg(not(debug_assertions))]
const INSTALLED_ICON_DIR: &str = "/usr/share/icons/hicolor/symbolic/apps";

/// A release binary names no build-tree path (TASK-4.1.1, `scripts/release-paths.sh`).
fn default_icon_dir() -> PathBuf {
    #[cfg(debug_assertions)]
    {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("data/icons/hicolor/symbolic/apps")
    }
    #[cfg(not(debug_assertions))]
    {
        PathBuf::from(INSTALLED_ICON_DIR)
    }
}

fn icon_dir(from_env: Option<std::ffi::OsString>, default: PathBuf) -> PathBuf {
    from_env
        .map(PathBuf::from)
        .filter(|path| path.is_dir())
        .unwrap_or(default)
}

pub fn icon_theme_path() -> String {
    icon_dir(std::env::var_os("COPPY_ICON_DIR"), default_icon_dir())
        .display()
        .to_string()
}

pub fn panel_label(title: &str) -> String {
    title
        .chars()
        .take(100)
        .filter(|&c| !coppy_core::title::is_bidi_control(c))
        .collect::<String>()
        .trim()
        .replace(['\n', '\r', '\t'], " ")
        .chars()
        .filter(|c| !c.is_control())
        .take(20)
        .collect()
}

/// `XAyatanaLabelGuide`'s value: the host may cut the label to this many characters.
pub const LABEL_GUIDE: &str = "20";

/// The SNI `ToolTip` shape: `(icon name, icon pixmaps, title, subtitle)`.
type ToolTip = (String, Vec<(i32, i32, Vec<u8>)>, String, String);

type MenuNode = (i32, HashMap<String, OwnedValue>, Vec<OwnedValue>);

fn pause_properties(paused: bool) -> HashMap<String, OwnedValue> {
    let mut props = HashMap::new();
    props.insert(
        "toggle-state".to_string(),
        OwnedValue::from(if paused { 1i32 } else { 0i32 }),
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
    // dbusmenu knows only `standard` and `separator`; a checkmark lives in `toggle-type`.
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

fn separator(id: i32) -> MenuNode {
    menu_item(id, "", "separator", false, None)
}

/// Any caller may ask for any number of ids: answer the menu's own, at most `GROUP_IDS_MAX`
/// (TASK-3.2.4-R6).
const GROUP_IDS_MAX: usize = 16;

fn group_ids(ids: Vec<i32>) -> Vec<i32> {
    if ids.is_empty() {
        return vec![0];
    }
    let mut seen = Vec::new();
    for id in ids {
        if (0..=ID_OPEN_SEPARATOR).contains(&id) && !seen.contains(&id) {
            seen.push(id);
            if seen.len() == GROUP_IDS_MAX {
                break;
            }
        }
    }
    seen
}

/// The same bound for the property names of a `GetGroupProperties` call (TASK-4.1.4-R1).
const PROPERTY_NAMES_MAX: usize = 32;

fn property_filter(names: Vec<String>) -> Vec<String> {
    let mut kept: Vec<String> = Vec::new();
    for name in names {
        if !kept.contains(&name) {
            kept.push(name);
            if kept.len() == PROPERTY_NAMES_MAX {
                break;
            }
        }
    }
    kept
}

fn menu_layout(state: &TrayState, parent: i32) -> MenuNode {
    let pause = i32::from(state.paused && !state.ignore_next);
    let labels = menu_labels();
    let children = vec![
        menu_item(ID_OPEN, &labels[0], "standard", true, None),
        separator(ID_OPEN_SEPARATOR),
        menu_item(ID_PAUSE, &labels[1], "standard", true, Some(pause)),
        menu_item(
            ID_IGNORE_NEXT,
            &labels[2],
            "standard",
            true,
            Some(i32::from(state.ignore_next)),
        ),
        separator(ID_SEPARATOR),
        menu_item(ID_PREFERENCES, &labels[3], "standard", true, None),
        menu_item(ID_QUIT, &labels[4], "standard", true, None),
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

/// Plasma's tray runs in `plasmashell`; its StatusNotifierWatcher belongs to `kded6`, which sends no click.
const PLASMA_HOST: &str = "org.kde.plasmashell";

/// Who may drive the item (ADR-018).
#[derive(Clone)]
struct HostCheck {
    host_owner: Arc<Mutex<Option<UniqueName<'static>>>>,
    bridge_owner: Arc<Mutex<Option<UniqueName<'static>>>>,
    plasma: bool,
}

impl HostCheck {
    /// `None` for a stranger; otherwise whether the host may hand the popup a paste target.
    async fn call(&self, connection: &zbus::Connection, header: &Header<'_>) -> Option<bool> {
        let sender = header.sender().map(UniqueName::as_str);
        let answer = if self.plasma {
            let owner = owner_of(connection, PLASMA_HOST).await;
            (owner.is_some() && owner.as_ref().map(UniqueName::as_str) == sender).then_some(true)
        } else {
            self.watcher_call(sender)
        };
        if answer.is_none() {
            tracing::info!(
                member = header.member().map(|member| member.as_str()).unwrap_or(""),
                "tray event ignored: the sender is not the desktop's tray"
            );
        }
        answer
    }

    /// Only the watcher's owner counts, and only gnome-shell, the GnomeBridge1 owner, brings a paste
    /// target: a free watcher name lets any process become the "host" (TASK-3.2.4-R2).
    fn watcher_call(&self, sender: Option<&str>) -> Option<bool> {
        let owner = self
            .host_owner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if sender.is_none() || owner.as_ref().map(UniqueName::as_str) != sender {
            return None;
        }
        let bridge = self
            .bridge_owner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Some(bridge.as_ref().map(UniqueName::as_str) == sender)
    }
}

async fn owner_of(connection: &zbus::Connection, name: &str) -> Option<UniqueName<'static>> {
    let reply = connection
        .call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "GetNameOwner",
            &(name),
        )
        .await
        .ok()?;
    let (owner,): (String,) = reply.body().deserialize().ok()?;
    zbus::names::OwnedUniqueName::try_from(owner)
        .ok()
        .map(|owner| owner.into_inner())
}

struct TrayItem {
    state: Arc<Mutex<TrayState>>,
    events: Sender<TrayEvent>,
    host: HostCheck,
}

#[zbus::interface(name = "org.kde.StatusNotifierItem")]
impl TrayItem {
    #[zbus(property)]
    fn category(&self) -> String {
        "ApplicationStatus".to_string()
    }

    #[zbus(property)]
    fn id(&self) -> String {
        "coppy".to_string()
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

    /// Ubuntu's AppIndicator reads the recent copy from here, not from the menu's root label.
    #[zbus(property, name = "XAyatanaLabel")]
    fn x_ayatana_label(&self) -> String {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .label
            .clone()
    }

    #[zbus(property, name = "XAyatanaLabelGuide")]
    fn x_ayatana_label_guide(&self) -> String {
        LABEL_GUIDE.to_string()
    }

    #[zbus(property)]
    fn tool_tip(&self) -> ToolTip {
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (
            state.icon_name.clone(),
            Vec::new(),
            state.tooltip.clone(),
            String::new(),
        )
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

    async fn activate(
        &self,
        #[zbus(connection)] connection: &zbus::Connection,
        #[zbus(header)] header: Header<'_>,
        x: i32,
        y: i32,
    ) {
        if let Some(shell) = self.host.call(connection, &header).await {
            let _ = self.events.try_send(TrayEvent::Activate(x, y, shell));
        }
    }

    async fn secondary_activate(
        &self,
        #[zbus(connection)] connection: &zbus::Connection,
        #[zbus(header)] header: Header<'_>,
        _x: i32,
        _y: i32,
    ) {
        if self.host.call(connection, &header).await.is_some() {
            let _ = self.events.try_send(TrayEvent::SecondaryActivate);
        }
    }

    async fn context_menu(
        &self,
        #[zbus(connection)] connection: &zbus::Connection,
        #[zbus(header)] header: Header<'_>,
        _x: i32,
        _y: i32,
    ) {
        // Ubuntu's host opens the menu itself; nothing here may run on a stranger's call.
        let _ = self.host.call(connection, &header).await;
    }
}

struct TrayMenu {
    state: Arc<Mutex<TrayState>>,
    events: Sender<TrayEvent>,
    host: HostCheck,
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
        property_names: Vec<String>,
    ) -> Vec<(i32, HashMap<String, OwnedValue>)> {
        let property_names = property_filter(property_names);
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        group_ids(ids)
            .into_iter()
            .map(|id| {
                let (_, mut props, _) = menu_layout(&state, id);
                if !property_names.is_empty() {
                    props.retain(|name, _| property_names.contains(name));
                }
                (id, props)
            })
            .collect()
    }

    async fn event(
        &self,
        #[zbus(connection)] connection: &zbus::Connection,
        #[zbus(header)] header: Header<'_>,
        id: i32,
        event_id: String,
        _data: OwnedValue,
        _timestamp: u32,
    ) {
        if event_id != "clicked" {
            return;
        }
        let Some(shell) = self.host.call(connection, &header).await else {
            return;
        };
        let action = match id {
            ID_OPEN => Some(MenuAction::Open(shell)),
            ID_PAUSE => Some(MenuAction::PauseCapture),
            ID_IGNORE_NEXT => Some(MenuAction::IgnoreNext),
            ID_PREFERENCES => Some(MenuAction::Preferences),
            ID_QUIT => Some(MenuAction::Quit),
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
    fn the_icon_directory_is_the_override_when_it_exists_else_the_default() {
        let dir = std::env::temp_dir();
        let default = PathBuf::from("/default");
        assert_eq!(icon_dir(Some(dir.clone().into()), default.clone()), dir);
        assert_eq!(
            icon_dir(Some("/no/such/dir".into()), default.clone()),
            default
        );
        assert_eq!(icon_dir(None, default.clone()), default);
    }

    /// Run by `cargo test --release`: the default a package's binary has.
    #[cfg(not(debug_assertions))]
    #[test]
    fn a_release_build_defaults_to_the_installed_icon_directory() {
        assert_eq!(default_icon_dir(), PathBuf::from(INSTALLED_ICON_DIR));
        assert!(!icon_theme_path().contains("coppy"));
    }

    #[test]
    fn a_group_request_is_bounded_and_answers_only_the_menus_own_ids() {
        assert_eq!(group_ids(Vec::new()), vec![0]);
        assert_eq!(group_ids(vec![6, -4, 99, 1]), vec![6, 1]);
        let flood: Vec<i32> = (0..100_000).map(|n| n % 8).collect();
        assert_eq!(group_ids(flood), (0..8).collect::<Vec<_>>());
    }

    #[test]
    fn a_property_name_list_is_deduplicated_and_capped() {
        let flood: Vec<String> = (0..100_000).map(|n| format!("p{}", n % 50)).collect();
        let kept = property_filter(flood);
        assert_eq!(kept.len(), PROPERTY_NAMES_MAX);
        assert_eq!(kept[..2], ["p0", "p1"]);
        assert_eq!(
            property_filter(vec!["label".into(), "label".into()]),
            ["label"]
        );
    }

    #[test]
    fn the_panel_label_cuts_and_normalises_the_unpinned_title() {
        let title = format!("  line one\nline two {}", "x".repeat(120));
        let label = panel_label(&title);
        assert_eq!(label.chars().count(), 20);
        assert!(!label.contains('\n'));
        assert!(!label.starts_with(' '));
        assert_eq!(panel_label("a\x1b[31mb\u{202E}c"), "a[31mbc");
    }

    #[test]
    fn every_menu_icon_has_a_paused_variant() {
        for icon in ["coppy", "clipboard", "scissors", "paperclip"] {
            assert!(icon_name(icon, true).contains("paused"));
            assert!(!icon_name(icon, false).contains("paused"));
        }
    }

    #[test]
    fn the_menu_layout_offers_open_first_and_keeps_ids_stable() {
        let state = TrayState {
            icon_name: String::new(),
            title: String::new(),
            tooltip: String::new(),
            label: String::new(),
            paused: false,
            ignore_next: false,
            revision: 1,
        };
        let (root, props, children) = menu_layout(&state, 0);
        assert_eq!(root, 0);
        assert_eq!(
            props
                .get("children-display")
                .and_then(|v| v.downcast_ref::<Str>().ok()),
            Some(Str::from("submenu"))
        );
        let ids: Vec<i32> = children
            .iter()
            .filter_map(|child| {
                child
                    .downcast_ref::<(i32, HashMap<String, OwnedValue>, Vec<OwnedValue>)>()
                    .ok()
                    .map(|node| node.0)
            })
            .collect();
        assert_eq!(
            ids,
            vec![
                ID_OPEN,
                ID_OPEN_SEPARATOR,
                ID_PAUSE,
                ID_IGNORE_NEXT,
                ID_SEPARATOR,
                ID_PREFERENCES,
                ID_QUIT
            ]
        );
    }
}
