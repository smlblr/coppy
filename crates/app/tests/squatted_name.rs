//! Squatted-name startup behaviour on the private session bus (TASK-0.3.1, Phase-0.2 carry-over):
//! `linuxxy` exits 1 when `io.github.smlblr.Linuxxy` is owned by something that does not serve
//! `App1`, and exits 0 when the owner answers `App1.Version` like a real first instance.
//!
//! This runs the real binary: only its process exit code shows what the user would see.
#![allow(clippy::unwrap_used)]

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

/// The login-bus guard of Phase-0.1 (`crates/core/tests/common/mod.rs`), inlined because
/// `tests/common` is per package.
fn assert_private_bus() {
    let address = std::env::var("DBUS_SESSION_BUS_ADDRESS")
        .expect("DBUS_SESSION_BUS_ADDRESS is unset — run under dbus-run-session");
    let is_login_bus = address.starts_with("unix:path=/run/user/") && address.ends_with("/bus");
    assert!(
        !is_login_bus,
        "DBUS_SESSION_BUS_ADDRESS is the login session bus — run under dbus-run-session"
    );
}

/// A first instance that answers `App1.Version`.
struct RealApp1;

#[interface(name = "io.github.smlblr.Linuxxy.App1")]
impl RealApp1 {
    #[zbus(property)]
    fn version(&self) -> &str {
        env!("CARGO_PKG_VERSION")
    }
}

async fn request_app_name(connection: &zbus::Connection) {
    connection
        .request_name_with_flags(
            linuxxy_core::app1::BUS_NAME,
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

    let output = Command::new(env!("CARGO_BIN_EXE_linuxxy"))
        .output()
        .expect("run the linuxxy binary");
    assert_eq!(output.status.code(), Some(1), "must exit 1, not 0");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("held by another process"),
        "stderr must name the squat, got: {stderr}"
    );
}

#[test]
fn name_held_by_a_real_linuxxy_exits_zero() {
    assert_private_bus();
    let _guard = bus_lock();

    let _first_instance = zbus::block_on(async {
        let connection = zbus::Connection::session().await.unwrap();
        connection
            .object_server()
            .at(linuxxy_core::app1::OBJECT_PATH, RealApp1)
            .await
            .unwrap();
        request_app_name(&connection).await;
        connection
    });

    let output = Command::new(env!("CARGO_BIN_EXE_linuxxy"))
        .output()
        .expect("run the linuxxy binary");
    assert_eq!(output.status.code(), Some(0));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("Linuxxy is already running"),
        "stderr must say it is already running, got: {stderr}"
    );
}
