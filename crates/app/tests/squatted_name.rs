//! Squatted-name startup behaviour on the private session bus (TASK-0.3.1, Phase-0.2 carry-over):
//! `coppy` exits 1 when `io.github.smlblr.Coppy` is owned by something that does not serve
//! `App1`, and exits 0 when the owner answers `App1.Version` like a real first instance.
//!
//! This runs the real binary: only its process exit code shows what the user would see.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::{
    process::Command,
    sync::{Mutex, MutexGuard},
};

use zbus::interface;

/// Both tests claim the app's well-known name on the one private bus of `dbus-run-session` — run
/// them one at a time.
static BUS_LOCK: Mutex<()> = Mutex::new(());

fn bus_lock() -> MutexGuard<'static, ()> {
    BUS_LOCK.lock().unwrap_or_else(|err| err.into_inner())
}

/// Rejects every session bus that is not the private one `dbus-run-session` starts: an unset
/// address (zbus then falls back to `$XDG_RUNTIME_DIR/bus`, the login bus) and any daemon whose
/// parent is not `dbus-run-session`. The address alone cannot tell them apart — a login bus
/// started by `dbus-launch` sits at `unix:abstract=…` (TASK-1.1.1, M0 review).
fn assert_private_bus() {
    let address = std::env::var("DBUS_SESSION_BUS_ADDRESS")
        .expect("DBUS_SESSION_BUS_ADDRESS is unset — run under dbus-run-session");
    let parent = zbus::block_on(async {
        let connection = zbus::Connection::session()
            .await
            .expect("connect to the session bus to check who runs it");
        let dbus = zbus::fdo::DBusProxy::new(&connection)
            .await
            .expect("the session bus must answer org.freedesktop.DBus");
        let daemon = dbus
            .get_connection_unix_process_id("org.freedesktop.DBus".try_into().expect("static name"))
            .await
            .expect("the bus must name the process serving org.freedesktop.DBus");
        let ppid = ppid_of(daemon).expect("read /proc/<pid>/stat of the bus daemon");
        comm_of(ppid).expect("read /proc/<ppid>/comm of the bus daemon's parent")
    });
    assert_eq!(
        parent, "dbus-run-sessio",
        "DBUS_SESSION_BUS_ADDRESS={address} is not the private bus `dbus-run-session` starts \
         (its daemon's parent is {parent:?}) — run the tests under dbus-run-session"
    );
}

/// Field 4 of `/proc/<pid>/stat`; the comm field can contain spaces, so split after the last ')'.
fn ppid_of(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let after_comm = stat.rsplit_once(')')?.1;
    after_comm.split_whitespace().nth(1)?.parse().ok()
}

fn comm_of(pid: u32) -> Option<String> {
    Some(
        std::fs::read_to_string(format!("/proc/{pid}/comm"))
            .ok()?
            .trim()
            .to_string(),
    )
}

/// A first instance that answers `App1.Version`.
struct RealApp1;

#[interface(name = "io.github.smlblr.Coppy.App1")]
impl RealApp1 {
    #[zbus(property)]
    fn version(&self) -> &str {
        env!("CARGO_PKG_VERSION")
    }
}

async fn request_app_name(connection: &zbus::Connection) {
    connection
        .request_name_with_flags(
            coppy_core::app1::BUS_NAME,
            zbus::fdo::RequestNameFlags::DoNotQueue.into(),
        )
        .await
        .unwrap();
}

#[test]
fn squatted_name_exits_one() {
    assert_private_bus();
    let _guard = bus_lock();

    // The double owns the name and serves nothing: zbus warns that method calls are lost when the
    // object server is up but no interface is registered, so nothing ever answers the app's
    // `App1.Version` read. The app's bounded read must turn that into a visible exit 1.
    let _squatter = zbus::block_on(async {
        let connection = zbus::Connection::session().await.unwrap();
        request_app_name(&connection).await;
        connection
    });

    let output = Command::new(env!("CARGO_BIN_EXE_coppy"))
        .output()
        .expect("run the coppy binary");
    assert_eq!(output.status.code(), Some(1), "must exit 1, not 0");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("held by another process"),
        "stderr must name the squat, got: {stderr}"
    );
}

#[test]
fn name_held_by_a_real_coppy_exits_zero() {
    assert_private_bus();
    let _guard = bus_lock();

    let _first_instance = zbus::block_on(async {
        let connection = zbus::Connection::session().await.unwrap();
        connection
            .object_server()
            .at(coppy_core::app1::OBJECT_PATH, RealApp1)
            .await
            .unwrap();
        request_app_name(&connection).await;
        connection
    });

    let output = Command::new(env!("CARGO_BIN_EXE_coppy"))
        .output()
        .expect("run the coppy binary");
    assert_eq!(output.status.code(), Some(0));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("Coppy is already running"),
        "stderr must say it is already running, got: {stderr}"
    );
}

/// C-096: one byte, since a zero limit still dumps into a `core_pattern` pipe. The silent owner
/// keeps the app in its bounded `App1.Version` read long enough to look at it.
#[test]
fn the_app_refuses_core_dumps() {
    assert_private_bus();
    let _guard = bus_lock();
    let _squatter = zbus::block_on(async {
        let connection = zbus::Connection::session().await.unwrap();
        request_app_name(&connection).await;
        connection
    });

    let mut app = Command::new(env!("CARGO_BIN_EXE_coppy"))
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("run the coppy binary");
    let limits = format!("/proc/{}/limits", app.id());
    let mut seen = Vec::new();
    for _ in 0..100 {
        let text = std::fs::read_to_string(&limits).unwrap_or_default();
        let line = text.lines().find(|l| l.starts_with("Max core file size"));
        seen = line
            .map(|l| l.split_whitespace().skip(4).map(String::from).collect())
            .unwrap_or(seen);
        if seen.first().is_some_and(|soft| soft == "1") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    app.wait().unwrap();
    assert_eq!(seen, ["1", "1", "bytes"], "soft and hard limit");
}
