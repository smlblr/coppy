//! Shared helpers for the core integration tests.

/// Rejects the two ways a bus test can silently reach the login bus: an unset address (zbus then
/// falls back to `$XDG_RUNTIME_DIR/bus`) and the systemd user-bus path (TASK-0.1.2).
pub fn assert_private_bus() {
    let address = std::env::var("DBUS_SESSION_BUS_ADDRESS")
        .expect("DBUS_SESSION_BUS_ADDRESS is unset — run under dbus-run-session");
    let is_login_bus = address.starts_with("unix:path=/run/user/") && address.ends_with("/bus");
    assert!(
        !is_login_bus,
        "DBUS_SESSION_BUS_ADDRESS is the login session bus — run under dbus-run-session"
    );
}
