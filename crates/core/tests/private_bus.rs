//! Guard proving every bus-dependent test runs on a private `dbus-run-session` bus, never the
//! user's login bus (TASK-0.1.2).
#![allow(clippy::unwrap_used)]

/// Rejects the two ways a test can silently reach the login bus: an unset address (zbus then
/// falls back to `$XDG_RUNTIME_DIR/bus` with no error) and the systemd user-bus path itself.
fn assert_private_bus() {
    let address = std::env::var("DBUS_SESSION_BUS_ADDRESS")
        .expect("DBUS_SESSION_BUS_ADDRESS is unset — run under dbus-run-session");
    let is_login_bus = address.starts_with("unix:path=/run/user/") && address.ends_with("/bus");
    assert!(
        !is_login_bus,
        "DBUS_SESSION_BUS_ADDRESS is the login session bus — run under dbus-run-session"
    );
}

#[test]
fn connects_to_a_private_session_bus() {
    assert_private_bus();
    let connection = zbus::blocking::Connection::session().expect("connect to the session bus");
    assert!(connection.unique_name().is_some());
}
