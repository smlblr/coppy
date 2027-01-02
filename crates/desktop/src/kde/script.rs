//! Loads Coppy's script into KWin and keeps it there (ADR-024, C-101).

use std::path::{Path, PathBuf};
use std::time::Duration;

use futures_lite::{StreamExt, future};
use zbus::names::BusName;

use super::bridge::{KWIN_NAME, PROTOCOL};
use super::capture::retry_delay;

const PLUGIN: &str = "coppy";
const INSTALLED: &str = "/usr/share/coppy/kwin/coppy.js";
/// KWin deletes an unloaded script later; until then `loadScript` answers −1.
const UNLOAD_LIMIT: Duration = Duration::from_secs(1);
const CALL_LIMIT: Duration = Duration::from_secs(4);
const HELLO_LIMIT: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScriptStatus {
    Running,
    /// §15 item 24: the shortcut is unavailable.
    Missing {
        why: String,
    },
}

/// Debug builds only: in a release build the variable would load any file into KWin.
pub fn script_path() -> PathBuf {
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os("COPPY_KWIN_SCRIPT") {
        return path.into();
    }
    INSTALLED.into()
}

/// `None` when `limit` passes first.
async fn within<T>(limit: Duration, work: impl Future<Output = T>) -> Option<T> {
    future::or(async { Some(work.await) }, async {
        async_io::Timer::after(limit).await;
        None
    })
    .await
}

async fn scripting<B, R>(connection: &zbus::Connection, method: &str, body: &B) -> zbus::Result<R>
where
    B: serde::Serialize + zbus::zvariant::DynamicType,
    R: serde::de::DeserializeOwned + zbus::zvariant::Type,
{
    connection
        .call_method(
            Some(KWIN_NAME),
            "/Scripting",
            Some("org.kde.kwin.Scripting"),
            method,
            body,
        )
        .await?
        .body()
        .deserialize()
}

async fn load(connection: &zbus::Connection, path: &Path) -> Result<(), String> {
    let call = |error: zbus::Error| format!("KWin scripting: {error}");
    let path = path.to_str().ok_or("the script path is not UTF-8")?;
    let _: bool = scripting(connection, "unloadScript", &(PLUGIN,))
        .await
        .map_err(call)?;
    let until = std::time::Instant::now() + UNLOAD_LIMIT;
    loop {
        let id: i32 = scripting(connection, "loadScript", &(path, PLUGIN))
            .await
            .map_err(call)?;
        if id >= 0 {
            break;
        }
        if std::time::Instant::now() >= until {
            return Err("the old script did not unload".to_string());
        }
        async_io::Timer::after(Duration::from_millis(50)).await;
    }
    scripting::<_, ()>(connection, "start", &())
        .await
        .map_err(call)
}

/// Only the script's own `Hello` proves it runs: `loadScript` answers an id for a missing file and
/// for a syntax error too (C-101).
async fn load_and_greet(
    connection: &zbus::Connection,
    path: &Path,
    hellos: &async_channel::Receiver<i32>,
) -> ScriptStatus {
    while hellos.try_recv().is_ok() {}
    let why = match within(CALL_LIMIT, load(connection, path)).await {
        None => "KWin did not answer".to_string(),
        Some(Err(why)) => why,
        Some(Ok(())) => match within(HELLO_LIMIT, hellos.recv()).await {
            Some(Ok(PROTOCOL)) => return ScriptStatus::Running,
            Some(Ok(other)) => format!("the script speaks protocol {other}"),
            Some(Err(_)) | None => "the script did not start".to_string(),
        },
    };
    let _ = within(
        CALL_LIMIT,
        scripting::<_, bool>(connection, "unloadScript", &(PLUGIN,)),
    )
    .await;
    ScriptStatus::Missing { why }
}

/// Loads the script now and for every new KWin, and again after 1, 2, 4, then every 8 s while it does not
/// run; `status` hears of a change only. The script
/// stays loaded when the app quits, so that a press can start it (§15 item 5).
pub async fn keep_loaded(
    connection: zbus::Connection,
    path: PathBuf,
    hellos: async_channel::Receiver<i32>,
    status: async_channel::Sender<ScriptStatus>,
) -> zbus::Result<()> {
    let dbus = zbus::fdo::DBusProxy::new(&connection).await?;
    let mut owners = dbus
        .receive_name_owner_changed_with_args(&[(0, KWIN_NAME)])
        .await?;
    let mut kwin = dbus
        .name_has_owner(BusName::from_static_str(KWIN_NAME)?)
        .await?;
    let mut failures = 0;
    loop {
        let mut retry = None;
        if kwin {
            let outcome = load_and_greet(&connection, &path, &hellos).await;
            let runs = outcome == ScriptStatus::Running;
            if (runs || failures == 0) && status.send(outcome).await.is_err() {
                break;
            }
            failures = if runs { 0 } else { failures + 1 };
            retry = (!runs).then(|| retry_delay(failures - 1));
        }
        let change = match retry {
            Some(delay) => match within(delay, owners.next()).await {
                Some(change) => change,
                None => continue,
            },
            None => owners.next().await,
        };
        let Some(change) = change else { break };
        kwin = change.args()?.new_owner().is_some();
        failures = 0;
    }
    Ok(())
}
