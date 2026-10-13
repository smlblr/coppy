//! Guard proving every bus-dependent test runs on a private `dbus-run-session` bus, never the
//! user's login bus (TASK-0.1.2).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

#[test]
fn connects_to_a_private_session_bus() {
    common::assert_private_bus();
    let connection = zbus::blocking::Connection::session().expect("connect to the session bus");
    assert!(connection.unique_name().is_some());
}
