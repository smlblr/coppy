//! The `App1` client (TASK-3.1.3): one socket-first session connection (ADR-013), the five calls,
//! the start-the-app path and the error-name → exit-code mapping. No GTK, no GLib.

use std::ffi::OsString;
use std::os::unix::process::CommandExt;
use std::time::Duration;

use coppy_core::app1::{BUS_NAME, INTERFACE, OBJECT_PATH};
use futures_lite::future;
use futures_lite::stream::StreamExt;

#[cfg(unix)]
use std::os::unix::ffi::OsStringExt;

/// What the app hands the CLI: the one settings read that needs GLib, and the executable the
/// start-the-app path spawns (tests point it at a helper).
#[derive(Clone, Copy)]
pub struct CliEnv {
    pub suppress_clear_alert: fn() -> Option<bool>,
    pub cli_paste: fn() -> Option<bool>,
    pub current_exe: fn() -> Option<std::path::PathBuf>,
}

impl CliEnv {
    pub fn process() -> Self {
        Self {
            suppress_clear_alert: || None,
            cli_paste: || None,
            current_exe: || std::env::current_exe().ok(),
        }
    }
}

/// One CLI failure: the documented exit code and the single stderr line.
#[derive(Debug)]
pub struct Failure {
    pub exit: u8,
    pub message: String,
}

impl Failure {
    pub fn new(exit: u8, message: impl Into<String>) -> Self {
        Self {
            exit,
            message: message.into(),
        }
    }
}

/// The app is not running: the CLI starts it once and retries (§5.12).
pub fn is_no_owner(error: &zbus::Error) -> bool {
    let by_name = |name: &zbus::names::OwnedErrorName| {
        matches!(
            name.as_str(),
            "org.freedesktop.DBus.Error.ServiceUnknown"
                | "org.freedesktop.DBus.Error.NameHasNoOwner"
        )
    };
    match error {
        zbus::Error::MethodError(name, _, _) => by_name(name),
        zbus::Error::FDO(inner) => matches!(
            **inner,
            zbus::fdo::Error::ServiceUnknown(_) | zbus::fdo::Error::NameHasNoOwner(_)
        ),
        _ => false,
    }
}

fn on_kde() -> bool {
    std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|desktops| {
        desktops
            .split(':')
            .any(|name| name.eq_ignore_ascii_case("KDE"))
    })
}

/// The error table of `API-CONTRACT.md`: exit and line by the error *name*, never its message.
pub fn failure(error: &zbus::Error) -> Failure {
    use gettextrs::gettext;
    let name = match error {
        zbus::Error::MethodError(name, _, _) => Some(name.as_str().to_string()),
        _ => None,
    };
    match name.as_deref() {
        Some("io.github.smlblr.Coppy.Error.NotFound") => Failure::new(3, gettext("No such item")),
        Some("io.github.smlblr.Coppy.Error.NoSuchType") => {
            Failure::new(3, gettext("The item has no such type"))
        }
        Some("io.github.smlblr.Coppy.Error.TooLarge") => Failure::new(
            4,
            gettext("This item is too large to set without focus (1 MiB)"),
        ),
        Some("io.github.smlblr.Coppy.Error.BridgeUnavailable") => Failure::new(
            4,
            if on_kde() {
                gettext(
                    "Clipboard capture is off — Coppy can't reach the KDE clipboard. It keeps trying.",
                )
            } else {
                gettext("The GNOME bridge is unavailable — see Preferences → Advanced")
            },
        ),
        Some("io.github.smlblr.Coppy.Error.InvalidArgument") => {
            Failure::new(5, gettext("The app refused the request (invalid argument)"))
        }
        _ => Failure::new(5, error.to_string()),
    }
}

/// zbus connects a unix socket on the `blocking` crate's pool (ADR-013's idle-CPU reason); the
/// app's own first choice is a socket connected here (main.rs `session_connection`).
pub async fn session_connection() -> zbus::Result<zbus::Connection> {
    match session_bus_path().and_then(|path| std::os::unix::net::UnixStream::connect(path).ok()) {
        Some(stream) => {
            zbus::connection::Builder::async_io_unix_stream(stream)
                .build()
                .await
        }
        None => zbus::Connection::session().await,
    }
}

fn session_bus_path() -> Option<std::path::PathBuf> {
    session_bus_path_from(
        std::env::var("DBUS_SESSION_BUS_ADDRESS").ok().as_deref(),
        std::env::var_os("XDG_RUNTIME_DIR").as_deref(),
    )
}

/// `DBUS_SESSION_BUS_ADDRESS`'s `unix:path=` entry (%-escaped), else `$XDG_RUNTIME_DIR/bus`.
pub fn session_bus_path_from(
    address: Option<&str>,
    runtime_dir: Option<&std::ffi::OsStr>,
) -> Option<std::path::PathBuf> {
    let Some(address) = address else {
        return runtime_dir.map(|dir| std::path::Path::new(dir).join("bus"));
    };
    let value = address
        .split(';')
        .filter_map(|entry| entry.strip_prefix("unix:"))
        .flat_map(|keys| keys.split(','))
        .find_map(|pair| pair.strip_prefix("path="))?;
    let mut bytes = Vec::with_capacity(value.len());
    let mut rest = value.as_bytes();
    while let Some((&byte, tail)) = rest.split_first() {
        if byte == b'%' && tail.len() >= 2 {
            let hex = std::str::from_utf8(&tail[..2]).ok()?;
            bytes.push(u8::from_str_radix(hex, 16).ok()?);
            rest = &tail[2..];
        } else {
            bytes.push(byte);
            rest = tail;
        }
    }
    Some(std::path::PathBuf::from(OsString::from_vec(bytes)))
}

/// Calls one `App1` method, starting the app once when nothing owns its name and retrying.
pub async fn call_with_start(
    env: &CliEnv,
    method: &str,
    body: &(impl serde::Serialize + zbus::zvariant::DynamicType),
) -> Result<zbus::Message, Failure> {
    let connection = session_connection()
        .await
        .map_err(|error| Failure::new(2, format!("cannot reach the session bus: {error}")))?;
    call_with_start_on(&connection, env, method, body).await
}

/// [`call_with_start`] on a given connection. Whether the name is owned is asked first: a call to an
/// unowned name with a service file is started by the bus itself, and a service that fails answers
/// with an error name the exit table does not know (exit 5), where "could not be started" is 2 (§5.12).
pub async fn call_with_start_on(
    connection: &zbus::Connection,
    env: &CliEnv,
    method: &str,
    body: &(impl serde::Serialize + zbus::zvariant::DynamicType),
) -> Result<zbus::Message, Failure> {
    let dbus = zbus::fdo::DBusProxy::new(connection)
        .await
        .map_err(|error| Failure::new(2, format!("cannot reach the session bus: {error}")))?;
    let name = zbus::names::BusName::try_from(BUS_NAME)
        .map_err(|_| Failure::new(2, "bad name".to_string()))?;
    if !dbus.name_has_owner(name).await.unwrap_or(false) {
        start_the_app(connection, env).await?;
    }
    let call = connection.call_method(Some(BUS_NAME), OBJECT_PATH, Some(INTERFACE), method, body);
    match call.await {
        Ok(reply) => Ok(reply),
        // The owner went away between the question and the call.
        Err(error) if is_no_owner(&error) => {
            start_the_app(connection, env).await?;
            connection
                .call_method(Some(BUS_NAME), OBJECT_PATH, Some(INTERFACE), method, body)
                .await
                .map_err(|error| failure(&error))
        }
        Err(error) => Err(failure(&error)),
    }
}

/// Security LOW 4 (TASK-3.1.3-R1): the app outlives the shell that ran the CLI, so it must not
/// hold that shell's working directory (an unmountable disk, a deleted folder).
fn spawn_command(executable: std::path::PathBuf) -> std::process::Command {
    let mut command = std::process::Command::new(executable);
    command
        .current_dir("/")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .process_group(0);
    command
}

/// How long the app gets to own its name, whichever way it is started (§5.12).
const START_LIMIT: Duration = Duration::from_secs(5);

/// A future that is ready after `limit`: the timer is a thread, so no runtime is needed.
async fn sleep(limit: Duration) {
    let state = std::sync::Arc::new(std::sync::Mutex::new((false, None::<std::task::Waker>)));
    let timer = state.clone();
    std::thread::spawn(move || {
        std::thread::sleep(limit);
        let mut guard = timer.lock().unwrap_or_else(|e| e.into_inner());
        guard.0 = true;
        if let Some(waker) = guard.1.take() {
            waker.wake();
        }
    });
    future::poll_fn(move |cx| {
        let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
        if guard.0 {
            std::task::Poll::Ready(())
        } else {
            guard.1 = Some(cx.waker().clone());
            std::task::Poll::Pending
        }
    })
    .await;
}

/// What D-Bus activation answered for the app's name.
enum Activation {
    /// Started, or already running: wait for the owner.
    Asked,
    /// No service file (the development build): spawn the executable ourselves.
    NoService,
}

/// `StartServiceByName` first: the bus starts the packaged unit (ADR-023). Anything but "started",
/// "already running" and "no such service" ends the command with the error's name.
async fn ask_activation(
    dbus: &zbus::fdo::DBusProxy<'_>,
    limit: Duration,
) -> Result<Activation, Failure> {
    use zbus::DBusError;
    let name = zbus::names::WellKnownName::try_from(BUS_NAME)
        .map_err(|_| Failure::new(2, "bad name".to_string()))?;
    let answer = future::or(
        async { Some(dbus.start_service_by_name(name, 0).await) },
        async {
            sleep(limit).await;
            None
        },
    )
    .await;
    match answer {
        None => Err(Failure::new(
            2,
            gettextrs::gettext("Coppy is not running and could not be started"),
        )),
        Some(Ok(_)) => Ok(Activation::Asked),
        Some(Err(zbus::fdo::Error::ServiceUnknown(_))) => Ok(Activation::NoService),
        Some(Err(error)) => Err(Failure::new(2, error.name().to_string())),
    }
}

/// Starts the app and waits up to 5 s for the name (§5.12): subscribe to `NameOwnerChanged`
/// **before** asking, or a fast claim is missed; ask D-Bus activation, and spawn the executable
/// detached only when no service file exists; then verify the owner.
pub async fn start_the_app(connection: &zbus::Connection, env: &CliEnv) -> Result<(), Failure> {
    start_the_app_within(connection, env, START_LIMIT).await
}

/// [`start_the_app`] with its limit as a parameter: the activation call and the wait for the owner
/// share one deadline, so the command never takes longer than `limit` to give up (§5.12).
pub async fn start_the_app_within(
    connection: &zbus::Connection,
    env: &CliEnv,
    limit: Duration,
) -> Result<(), Failure> {
    let deadline = std::time::Instant::now() + limit;
    let dbus = zbus::fdo::DBusProxy::new(connection)
        .await
        .map_err(|error| Failure::new(2, format!("cannot reach the session bus: {error}")))?;
    let mut changes = dbus
        .receive_name_owner_changed_with_args(&[(0, BUS_NAME)])
        .await
        .map_err(|error| Failure::new(2, format!("cannot watch the app name: {error}")))?;

    if let Activation::NoService = ask_activation(&dbus, limit).await? {
        let executable = (env.current_exe)()
            .ok_or_else(|| Failure::new(2, gettextrs::gettext("Coppy could not be started")))?;
        spawn_command(executable)
            .spawn()
            .map_err(|_| Failure::new(2, gettextrs::gettext("Coppy could not be started")))?;
    }

    let bus_name = zbus::names::BusName::try_from(BUS_NAME)
        .map_err(|_| Failure::new(2, "bad name".to_string()))?;
    let appeared = future::or(
        async {
            while let Some(signal) = changes.next().await {
                if let Ok(args) = signal.args() {
                    if args.new_owner.is_some() {
                        return true;
                    }
                }
            }
            false
        },
        async {
            // Measured (TASK-3.1.3): under this one-shot `futures_lite::block_on` the
            // NameOwnerChanged stream never delivers, so the owner check is what decides — and a
            // started app holds its name, so a 50 ms check cannot miss it.
            while std::time::Instant::now() < deadline {
                futures_lite::future::yield_now().await;
                if dbus.name_has_owner(bus_name.clone()).await.unwrap_or(false) {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            false
        },
    )
    .await;
    if !appeared {
        return Err(Failure::new(
            2,
            gettextrs::gettext("Coppy is not running and could not be started"),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_spawned_app_runs_from_the_root_directory() {
        let command = super::spawn_command(std::path::PathBuf::from("/bin/true"));
        assert_eq!(command.get_current_dir(), Some(std::path::Path::new("/")));
    }
}
