//! The GNOME bridge client: `GnomeBridge1`'s two properties, probed once at start-up and then
//! tracked through `NameOwnerChanged` (TASK-0.3.1; PROJECT-PLAN §2.4).

use futures_lite::stream::StreamExt;
use zbus::fdo;
use zbus::names::BusName;
use zbus::proxy;

use crate::{BridgeState, MissingReason, Probe, ProtocolCompatibility, classify};

/// `GnomeBridge1`'s well-known name (PROJECT-PLAN §2.4).
pub const BRIDGE_BUS_NAME: &str = "io.github.smlblr.Linuxxy.GnomeBridge";

/// `GnomeBridge1`'s object path (PROJECT-PLAN §2.4).
pub const BRIDGE_OBJECT_PATH: &str = "/io/github/smlblr/Linuxxy/GnomeBridge";

/// GNOME Shell's own well-known name: the only connection the probe trusts with the bridge name.
/// The extension owns `BRIDGE_BUS_NAME` on the shell's connection and releases it on every screen
/// lock, so a same-user impostor can claim it meanwhile (Phase-0.2 carry-over, TASK-0.3.1).
pub const SHELL_BUS_NAME: &str = "org.gnome.Shell";

#[proxy(
    interface = "io.github.smlblr.Linuxxy.GnomeBridge1",
    default_service = "io.github.smlblr.Linuxxy.GnomeBridge",
    default_path = "/io/github/smlblr/Linuxxy/GnomeBridge"
)]
trait GnomeBridge1 {
    // `emits_changed_signal = "false"`: GnomeBridge1 never emits `PropertiesChanged` (PROJECT-PLAN
    // §2.4 — the values cannot change while the extension runs), so nothing here may be answered
    // from a property cache (TASK-0.3.1's trap).
    #[zbus(property(emits_changed_signal = "false"))]
    fn protocol_version(&self) -> zbus::Result<u32>;

    #[zbus(property(emits_changed_signal = "false"))]
    fn shell_version(&self) -> zbus::Result<String>;
}

/// Probe the bridge once. It is trusted only when GNOME Shell's own connection owns
/// `BRIDGE_BUS_NAME`; every failure resolves to [`BridgeState::Missing`], never to an error — a
/// half-disabled extension must not take the app down (TASK-0.3.1).
pub async fn probe(connection: &zbus::Connection) -> Probe {
    let dbus = match fdo::DBusProxy::new(connection).await {
        Ok(dbus) => dbus,
        Err(_) => return Probe::missing(MissingReason::ReadFailed),
    };
    let bridge_owner = match dbus
        .get_name_owner(BusName::from_static_str(BRIDGE_BUS_NAME).expect("static bus name"))
        .await
    {
        Ok(owner) => owner,
        Err(_) => return Probe::missing(MissingReason::NoOwner),
    };
    let shell_owner = match dbus
        .get_name_owner(BusName::from_static_str(SHELL_BUS_NAME).expect("static bus name"))
        .await
    {
        Ok(owner) => owner,
        Err(_) => return Probe::missing(MissingReason::NonShellOwner),
    };
    if bridge_owner != shell_owner {
        return Probe::missing(MissingReason::NonShellOwner);
    }

    match read_properties(connection).await {
        Ok((protocol, shell_version)) => match classify(protocol) {
            ProtocolCompatibility::Accepted => Probe {
                state: BridgeState::Ok {
                    protocol,
                    shell_version,
                },
                reason: None,
            },
            ProtocolCompatibility::Incompatible => Probe {
                state: BridgeState::Incompatible { protocol },
                reason: None,
            },
        },
        Err(_) => Probe::missing(MissingReason::ReadFailed),
    }
}

/// Keep [`probe`]'s result current: probe once now, then re-probe on every `NameOwnerChanged` for
/// `BRIDGE_BUS_NAME`, calling `on_change` only when the result actually changed (TASK-0.3.1: "log
/// the state and every change").
pub async fn track(
    connection: &zbus::Connection,
    mut on_change: impl FnMut(Probe),
) -> zbus::Result<()> {
    let mut last = probe(connection).await;
    on_change(last.clone());

    let dbus = fdo::DBusProxy::new(connection).await?;
    let mut changes = dbus
        .receive_name_owner_changed_with_args(&[(0, BRIDGE_BUS_NAME)])
        .await?;
    while changes.next().await.is_some() {
        let next = probe(connection).await;
        if next != last {
            last = next.clone();
            on_change(next);
        }
    }
    Ok(())
}

async fn read_properties(connection: &zbus::Connection) -> zbus::Result<(u32, String)> {
    // A fresh, uncached proxy per read: after the extension reloads at a new version, a cached one
    // could still report the old protocol (TASK-0.3.1's trap).
    let bridge = GnomeBridge1Proxy::builder(connection)
        .cache_properties(proxy::CacheProperties::No)
        .build()
        .await?;
    let protocol = bridge.protocol_version().await?;
    let shell_version = bridge.shell_version().await?;
    Ok((protocol, shell_version))
}
