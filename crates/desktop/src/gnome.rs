//! The GNOME bridge client: `GnomeBridge1`'s properties, probed once at start-up and then
//! tracked through `NameOwnerChanged` (TASK-0.3.1; PROJECT-PLAN §2.4); the popup members'
//! proxy surface joined in TASK-2.2.3.

use std::time::Duration;

use futures_lite::stream::StreamExt;
use futures_lite::{future, stream};
use zbus::fdo;
use zbus::names::{BusName, UniqueName};
use zbus::proxy;

use crate::{BridgeState, MissingReason, Probe, ProtocolCompatibility, classify};

pub mod capture;
pub mod popup;

/// `GnomeBridge1`'s well-known name (PROJECT-PLAN §2.4).
pub const BRIDGE_BUS_NAME: &str = "io.github.smlblr.Coppy.GnomeBridge";

/// `GnomeBridge1`'s object path (PROJECT-PLAN §2.4).
pub const BRIDGE_OBJECT_PATH: &str = "/io/github/smlblr/Coppy/GnomeBridge";

/// The extension's UUID; `org.gnome.Shell.Extensions` answers for it (TASK-3.1.5).
pub const EXTENSION_UUID: &str = "coppy@smlblr.github.io";

const EXTENSIONS_OBJECT_PATH: &str = "/org/gnome/Shell/Extensions";
const EXTENSIONS_INTERFACE: &str = "org.gnome.Shell.Extensions";

/// GNOME Shell's own well-known name: the only connection the probe trusts with the bridge name.
/// The extension owns `BRIDGE_BUS_NAME` on the shell's connection and releases it on every screen
/// lock, so a same-user impostor can claim it meanwhile (Phase-0.2 carry-over, TASK-0.3.1).
pub const SHELL_BUS_NAME: &str = "org.gnome.Shell";

/// How long a property read may take before the bridge counts as unreadable: an owner that never
/// answers must not freeze the tracker (same bound as the app's single-instance read).
const READ_TIMEOUT: Duration = Duration::from_secs(2);

#[proxy(
    interface = "io.github.smlblr.Coppy.GnomeBridge1",
    default_service = "io.github.smlblr.Coppy.GnomeBridge",
    default_path = "/io/github/smlblr/Coppy/GnomeBridge"
)]
pub(crate) trait GnomeBridge1 {
    // `emits_changed_signal = "false"`: GnomeBridge1 never emits `PropertiesChanged` (PROJECT-PLAN
    // §2.4 — the values cannot change while the extension runs), so nothing here may be answered
    // from a property cache (TASK-0.3.1's trap).
    #[zbus(property(emits_changed_signal = "false"))]
    fn protocol_version(&self) -> zbus::Result<u32>;

    #[zbus(property(emits_changed_signal = "false"))]
    fn shell_version(&self) -> zbus::Result<String>;

    /// Read at each opening, never cached: a dock or panel can move between two.
    #[zbus(property(emits_changed_signal = "false"))]
    fn work_areas(&self) -> zbus::Result<Vec<(i32, i32, i32, i32)>>;

    #[zbus(signal)]
    fn selection_changed(
        &self,
        serial: u64,
        selection: String,
        mime_types: Vec<String>,
        app_id: String,
        wm_class: String,
        from_coppy: bool,
    ) -> zbus::Result<()>;

    fn read_selection(
        &self,
        serial: u64,
        mime_type: &str,
        fd: zbus::zvariant::Fd<'_>,
    ) -> zbus::Result<u64>;

    #[zbus(signal)]
    fn shortcut_activated(
        &self,
        focus_token: u32,
        pointer_x: i32,
        pointer_y: i32,
        app_id: String,
        wm_class: String,
    ) -> zbus::Result<()>;

    fn present_popup(
        &self,
        request: std::collections::HashMap<String, zbus::zvariant::OwnedValue>,
    ) -> zbus::Result<String>;

    fn return_focus_and_paste(&self, focus_token: u32, key_combo: &str) -> zbus::Result<String>;

    fn target_is_terminal(&self, focus_token: u32) -> zbus::Result<bool>;

    fn slide_popup(&self, extra_width: i32) -> zbus::Result<String>;

    /// TASK-3.1.1: a token for the focused window now (openings without a shortcut). The token
    /// table lives in the extension; 0 and empty strings mean "no target".
    fn focus_target(&self) -> zbus::Result<(u32, String, String)>;

    /// TASK-3.1.1: own the clipboard in the shell without focus, one type ≤ 1 MiB.
    fn write_selection(&self, mime_type: &str, bytes: Vec<u8>) -> zbus::Result<()>;

    /// TASK-3.2.4-R3: the app's request for the extension's panel button.
    fn set_panel_icon(
        &self,
        state: std::collections::HashMap<String, zbus::zvariant::OwnedValue>,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    fn popup_moved(&self, rel_x: f64, rel_y: f64) -> zbus::Result<()>;
}

/// Where installed extensions are looked for (§15 items 1–2): `$XDG_DATA_HOME` and every
/// `$XDG_DATA_DIRS` entry. A parameter, so tests pass temp dirs (TASK-3.1.5-R1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XdgRoots {
    pub data_home: Option<std::path::PathBuf>,
    pub data_dirs: String,
}

impl XdgRoots {
    pub fn from_env() -> Self {
        let data_home = std::env::var_os("XDG_DATA_HOME")
            .map(std::path::PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME")
                    .map(|home| std::path::PathBuf::from(home).join(".local/share"))
            });
        let data_dirs = std::env::var("XDG_DATA_DIRS")
            .unwrap_or_else(|_| "/usr/local/share:/usr/share".to_string());
        Self {
            data_home,
            data_dirs,
        }
    }
}

/// Probe the bridge once. It is trusted only when GNOME Shell's own connection owns
/// `BRIDGE_BUS_NAME`; every failure resolves to [`BridgeState::Missing`], never to an error — a
/// half-disabled extension must not take the app down (TASK-0.3.1).
pub async fn probe(connection: &zbus::Connection, roots: &XdgRoots) -> Probe {
    let dbus = match fdo::DBusProxy::new(connection).await {
        Ok(dbus) => dbus,
        Err(_) => return Probe::missing(MissingReason::ReadFailed),
    };
    let bridge_owner = match name_owner(&dbus, BRIDGE_BUS_NAME).await {
        Some(owner) => owner,
        // §15 items 1–3 and 22: ask the shell whose extension this is.
        None => return Probe::missing(shell_missing_reason(connection, roots).await),
    };
    let shell_owner = match name_owner(&dbus, SHELL_BUS_NAME).await {
        Some(owner) => owner,
        None => return Probe::missing(MissingReason::NonShellOwner),
    };
    if bridge_owner != shell_owner {
        return Probe::missing(MissingReason::NonShellOwner);
    }

    // Read from the unique name just checked, not the well-known one: a process that takes the
    // bridge name between the check and the read must not be the one that answers.
    let read = read_properties(connection, bridge_owner.clone());
    let timed = future::or(async { Some(read.await) }, async {
        async_io::Timer::after(READ_TIMEOUT).await;
        None
    });
    match timed.await.unwrap_or(Err(zbus::Error::InvalidReply)) {
        Ok((protocol, shell_version)) => match classify(protocol) {
            ProtocolCompatibility::Accepted => Probe {
                state: BridgeState::Ok {
                    protocol,
                    shell_version,
                },
                reason: None,
                unique_name: Some(bridge_owner),
            },
            ProtocolCompatibility::Incompatible => Probe {
                state: BridgeState::Incompatible { protocol },
                reason: None,
                unique_name: None,
            },
        },
        Err(_) => Probe::missing(MissingReason::ReadFailed),
    }
}

/// Keep [`probe`]'s result current: probe once now, then re-probe on every `NameOwnerChanged` for
/// `BRIDGE_BUS_NAME` or `SHELL_BUS_NAME`, calling `on_change` only when the result actually changed
/// (TASK-0.3.1: "log the state and every change").
pub async fn track(
    connection: &zbus::Connection,
    roots: &XdgRoots,
    mut on_change: impl FnMut(Probe),
) -> zbus::Result<()> {
    // Subscribe before the first probe, or a name that appears in between is never seen. All
    // three streams are raw match rules so they compose (`stream::or` needs one item type).
    let dbus = fdo::DBusProxy::new(connection).await?;
    let bridge_changes = signal_stream(
        connection,
        "org.freedesktop.DBus",
        "org.freedesktop.DBus",
        "NameOwnerChanged",
        Some(BRIDGE_BUS_NAME),
    )
    .await?;
    let shell_changes = signal_stream(
        connection,
        "org.freedesktop.DBus",
        "org.freedesktop.DBus",
        "NameOwnerChanged",
        Some(SHELL_BUS_NAME),
    )
    .await?;
    // The shell also reports the extension's own state (`enable`, a crash, an update); its sender
    // is checked against the shell's connection in the loop (TASK-3.1.5).
    let state_changes = signal_stream(
        connection,
        SHELL_BUS_NAME,
        EXTENSIONS_INTERFACE,
        "ExtensionStateChanged",
        Some(EXTENSION_UUID),
    )
    .await?;
    let mut changes = stream::or(stream::or(bridge_changes, shell_changes), state_changes);

    let mut last = probe(connection, roots).await;
    on_change(last.clone());

    while let Some(Ok(message)) = changes.next().await {
        // Only the shell's own connection may report a state change, and only for our UUID.
        if message.header().interface().map(|iface| iface.as_str()) == Some(EXTENSIONS_INTERFACE) {
            let shell_owner = name_owner(&dbus, SHELL_BUS_NAME).await;
            let sender = message.header().sender().map(|sender| sender.to_string());
            if sender != shell_owner.map(|owner| owner.to_string()) {
                continue;
            }
            let ours = message
                .body()
                .deserialize::<(
                    String,
                    std::collections::HashMap<String, zbus::zvariant::OwnedValue>,
                )>()
                .map(|(uuid, _)| uuid == EXTENSION_UUID)
                .unwrap_or(false);
            if !ours {
                continue;
            }
        }
        let next = probe(connection, roots).await;
        if next != last {
            last = next.clone();
            on_change(next);
        }
    }
    Ok(())
}

/// Why the bridge name has no owner (TASK-3.1.5). GNOME 50 serves `org.gnome.Shell.Extensions`
/// as its own **activatable service** (`/usr/share/dbus-1/services/…service`, measured — it is
/// not on the shell's connection), so the well-known name is the destination; the answer only
/// drives banners, and the bridge name's own owner check stays the security boundary.
async fn shell_missing_reason(connection: &zbus::Connection, roots: &XdgRoots) -> MissingReason {
    let Some(info) = read_extension_info(connection).await else {
        return MissingReason::NoOwner;
    };
    if info.is_empty() {
        return if extension_installed(roots) {
            MissingReason::NeedsLogout
        } else {
            MissingReason::NotInstalled
        };
    }
    // GNOME 50's ExtensionState, read from the installed shell: ACTIVE 1, INACTIVE 2, ERROR 3,
    // OUT_OF_DATE 4, DOWNLOADING 5, INITIALIZED 6, DEACTIVATING 7, ACTIVATING 8.
    // The service reports `state` as a double (`<2.0>`); accept either form.
    let state = info
        .get("state")
        .and_then(|value| {
            u32::try_from(value.clone()).ok().or_else(|| {
                f64::try_from(value.clone())
                    .ok()
                    .and_then(|number| u32::try_from(number as i64).ok())
            })
        })
        .unwrap_or(0);
    match state {
        2 | 6 => MissingReason::Disabled,
        4 => MissingReason::OutOfDate,
        3 => MissingReason::Error,
        // ACTIVE without a bridge owner is the extension between `enable()` steps.
        _ => MissingReason::NoOwner,
    }
}

/// The well-known name (the bus activates the service); its interface and object path.
const EXTENSIONS_BUS_NAME: &str = "org.gnome.Shell.Extensions";

async fn read_extension_info(
    connection: &zbus::Connection,
) -> Option<std::collections::HashMap<String, zbus::zvariant::OwnedValue>> {
    let call = connection.call_method(
        Some(EXTENSIONS_BUS_NAME),
        EXTENSIONS_OBJECT_PATH,
        Some(EXTENSIONS_INTERFACE),
        "GetExtensionInfo",
        &(EXTENSION_UUID,),
    );
    let timed = future::or(async { call.await.ok() }, async {
        async_io::Timer::after(READ_TIMEOUT).await;
        None
    });
    timed.await?.body().deserialize().ok()
}

/// Whether an extension directory exists under `$XDG_DATA_HOME` or any `$XDG_DATA_DIRS` entry.
fn extension_installed(roots: &XdgRoots) -> bool {
    roots
        .data_home
        .as_deref()
        .into_iter()
        .chain(
            roots
                .data_dirs
                .split(':')
                .filter(|entry| !entry.is_empty())
                .map(std::path::Path::new),
        )
        .any(|root| {
            root.join("gnome-shell/extensions")
                .join(EXTENSION_UUID)
                .is_dir()
        })
}

/// §16.4 item 2: called only from an explicit button press (Phase-3.2); `EnableExtension` on the
/// shell's verified unique name (TASK-3.1.5).
pub async fn enable_extension(connection: &zbus::Connection) -> zbus::Result<bool> {
    let call = connection.call_method(
        Some(EXTENSIONS_BUS_NAME),
        EXTENSIONS_OBJECT_PATH,
        Some(EXTENSIONS_INTERFACE),
        "EnableExtension",
        &(EXTENSION_UUID,),
    );
    let reply = bounded(call).await?;
    reply.body().deserialize()
}

/// §16.4 item 2's second action: GNOME's own confirmation dialog (mode 0, never 1 or 2).
pub async fn log_out(connection: &zbus::Connection) -> zbus::Result<()> {
    let call = connection.call_method(
        Some("org.gnome.SessionManager"),
        "/org/gnome/SessionManager",
        Some("org.gnome.SessionManager"),
        "Logout",
        &(0u32,),
    );
    bounded(call).await.map(|_| ())
}

async fn bounded(
    call: impl std::future::Future<Output = zbus::Result<zbus::Message>>,
) -> zbus::Result<zbus::Message> {
    let timed = future::or(async { Some(call.await) }, async {
        async_io::Timer::after(READ_TIMEOUT).await;
        None
    });
    timed
        .await
        .unwrap_or_else(|| Err(zbus::Error::Failure("bridge call timed out".to_string())))
}

/// The bus filters by `sender`, so another peer's signal never wakes the app or reaches the parser.
async fn signal_stream(
    connection: &zbus::Connection,
    sender: &str,
    interface: &str,
    member: &str,
    arg0: Option<&str>,
) -> zbus::Result<zbus::MessageStream> {
    let mut rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender(sender)
        .map_err(|_| zbus::Error::Failure("signal rule".to_string()))?
        .interface(interface)
        .map_err(|_| zbus::Error::Failure("signal rule".to_string()))?
        .member(member)
        .map_err(|_| zbus::Error::Failure("signal rule".to_string()))?;
    if let Some(arg0) = arg0 {
        rule = rule
            .arg(0, arg0)
            .map_err(|_| zbus::Error::Failure("signal rule".to_string()))?;
    }
    zbus::MessageStream::for_match_rule(rule.build(), connection, None).await
}

async fn name_owner(dbus: &fdo::DBusProxy<'_>, name: &'static str) -> Option<UniqueName<'static>> {
    let name = BusName::try_from(name).ok()?;
    dbus.get_name_owner(name)
        .await
        .ok()
        .map(|owner| owner.into_inner().into_owned())
}

async fn read_properties(
    connection: &zbus::Connection,
    owner: UniqueName<'static>,
) -> zbus::Result<(u32, String)> {
    // A fresh, uncached proxy per read: after the extension reloads at a new version, a cached one
    // could still report the old protocol (TASK-0.3.1's trap).
    let bridge = GnomeBridge1Proxy::builder(connection)
        .destination(owner)?
        .cache_properties(proxy::CacheProperties::No)
        .build()
        .await?;
    let protocol = bridge.protocol_version().await?;
    let shell_version = bridge.shell_version().await?;
    Ok((protocol, shell_version))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn roots(data_home: Option<&std::path::Path>, data_dirs: &str) -> XdgRoots {
        XdgRoots {
            data_home: data_home.map(std::path::Path::to_path_buf),
            data_dirs: data_dirs.to_string(),
        }
    }

    #[test]
    fn the_directory_rule_walks_both_xdg_roots() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let system = temp.path().join("system");
        assert!(!extension_installed(&roots(Some(&home), "")));
        assert!(!extension_installed(&roots(
            Some(&home),
            system.to_str().unwrap()
        )));

        let installed = home.join("gnome-shell/extensions").join(EXTENSION_UUID);
        std::fs::create_dir_all(&installed).unwrap();
        assert!(extension_installed(&roots(Some(&home), "")));
        // A directory only under a `$XDG_DATA_DIRS` entry counts too.
        let system_installed = system.join("gnome-shell/extensions").join(EXTENSION_UUID);
        std::fs::create_dir_all(&system_installed).unwrap();
        assert!(extension_installed(&roots(None, system.to_str().unwrap())));
        assert!(!extension_installed(&roots(None, "")));
    }
}
