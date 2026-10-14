//! `linuxxy-desktop` bridge-state tests on the private session bus (TASK-0.3.1).
//!
//! The doubles here are test servers under `tests/`, not CONSTITUTION §11 mocks: they stand in for
//! the extension's `GnomeBridge1` to reach the states a running extension cannot produce
//! (VERSION plan §8).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::{
    sync::{Mutex, MutexGuard, mpsc},
    thread,
    time::Duration,
};

use linuxxy_desktop::{BridgeState, MissingReason, Probe, ProtocolCompatibility, classify, gnome};
use zbus::interface;

/// The tests share the one private bus of `dbus-run-session`, and every test asserts on who owns
/// the bridge name — run them one at a time.
static BUS_LOCK: Mutex<()> = Mutex::new(());

/// Take the bus for one test. A double dropped by the previous test may still own its names until
/// the bus daemon processes the disconnect, so wait for both names to be free first (M0 review).
fn bus_lock() -> MutexGuard<'static, ()> {
    let guard = BUS_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    zbus::block_on(async {
        let connection = zbus::Connection::session().await.unwrap();
        let dbus = zbus::fdo::DBusProxy::new(&connection).await.unwrap();
        for _ in 0..200 {
            let mut taken = false;
            for name in [gnome::BRIDGE_BUS_NAME, gnome::SHELL_BUS_NAME] {
                taken |= dbus.name_has_owner(name.try_into().unwrap()).await.unwrap();
            }
            if !taken {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("a previous test's double still owns the bridge or Shell name after 2 s");
    });
    guard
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

/// A `GnomeBridge1` test double.
struct FakeBridge {
    protocol: u32,
    shell_version: &'static str,
}

#[interface(name = "io.github.smlblr.Linuxxy.GnomeBridge1")]
impl FakeBridge {
    #[zbus(property)]
    fn protocol_version(&self) -> u32 {
        self.protocol
    }

    #[zbus(property)]
    fn shell_version(&self) -> &str {
        self.shell_version
    }
}

/// A double whose `ProtocolVersion` has the wrong D-Bus type (`s` instead of `u`).
struct MalformedBridge;

#[interface(name = "io.github.smlblr.Linuxxy.GnomeBridge1")]
impl MalformedBridge {
    #[zbus(property)]
    fn protocol_version(&self) -> &str {
        "1"
    }

    #[zbus(property)]
    fn shell_version(&self) -> &str {
        "50.1"
    }
}

/// Claim the Shell's name, then the bridge name, on `connection` (order: see [`fake_bridge`]).
async fn claim_as_shell(connection: &zbus::Connection) {
    for name in [gnome::SHELL_BUS_NAME, gnome::BRIDGE_BUS_NAME] {
        connection
            .request_name_with_flags(name, zbus::fdo::RequestNameFlags::DoNotQueue.into())
            .await
            .unwrap();
    }
}

/// Serve `protocol` as `GnomeBridge1` and claim the bridge name. `as_shell` also claims
/// `org.gnome.Shell` on the same connection — how the double stands in for the shell's own
/// connection, which the probe requires before it trusts the bridge (Phase-0.2 carry-over).
///
/// The shell's name is claimed first: an extension only appears inside a running shell, and the
/// tracker re-probes on bridge-name changes alone, so the other order would leave it seeing a
/// bridge owner without a shell.
async fn fake_bridge(protocol: u32, as_shell: bool) -> zbus::Connection {
    let connection = zbus::Connection::session().await.unwrap();
    connection
        .object_server()
        .at(
            gnome::BRIDGE_OBJECT_PATH,
            FakeBridge {
                protocol,
                shell_version: "50.1",
            },
        )
        .await
        .unwrap();
    if as_shell {
        connection
            .request_name_with_flags(
                gnome::SHELL_BUS_NAME,
                zbus::fdo::RequestNameFlags::DoNotQueue.into(),
            )
            .await
            .unwrap();
    }
    connection
        .request_name_with_flags(
            gnome::BRIDGE_BUS_NAME,
            zbus::fdo::RequestNameFlags::DoNotQueue.into(),
        )
        .await
        .unwrap();
    connection
}

#[test]
fn classify_accepts_only_the_current_protocol() {
    // v1 accepts {N−1, N} ∩ {p ≥ 1} = {1} (PROJECT-PLAN §2.4; PHASE-0.3-PLAN §4).
    assert_eq!(classify(0), ProtocolCompatibility::Incompatible);
    assert_eq!(classify(1), ProtocolCompatibility::Accepted);
    assert_eq!(classify(2), ProtocolCompatibility::Incompatible);
    assert_eq!(classify(99), ProtocolCompatibility::Incompatible);
}

#[test]
fn probe_reports_missing_without_an_owner() {
    assert_private_bus();
    let _guard = bus_lock();

    zbus::block_on(async {
        let connection = zbus::Connection::session().await.unwrap();
        let probe = gnome::probe(&connection).await;
        assert_eq!(probe, Probe::missing(MissingReason::NoOwner));
    });
}

#[test]
fn probe_reports_incompatible_protocol_from_the_double() {
    assert_private_bus();
    let _guard = bus_lock();

    zbus::block_on(async {
        let _double = fake_bridge(99, true).await;
        let connection = zbus::Connection::session().await.unwrap();
        let probe = gnome::probe(&connection).await;
        assert_eq!(
            probe,
            Probe {
                state: BridgeState::Incompatible { protocol: 99 },
                reason: None,
                unique_name: None,
            }
        );
    });
}

#[test]
fn probe_rejects_an_owner_that_is_not_the_shell() {
    assert_private_bus();
    let _guard = bus_lock();

    zbus::block_on(async {
        // Protocol 1 would classify as `Ok` — only the Shell-ownership rule keeps an impostor at
        // `Missing` (Phase-0.2 carry-over).
        let _double = fake_bridge(1, false).await;
        let connection = zbus::Connection::session().await.unwrap();
        let probe = gnome::probe(&connection).await;
        assert_eq!(probe, Probe::missing(MissingReason::NonShellOwner));
    });
}

#[test]
fn probe_reports_read_failed_for_a_malformed_property() {
    assert_private_bus();
    let _guard = bus_lock();

    zbus::block_on(async {
        let double = zbus::Connection::session().await.unwrap();
        double
            .object_server()
            .at(gnome::BRIDGE_OBJECT_PATH, MalformedBridge)
            .await
            .unwrap();
        claim_as_shell(&double).await;
        let connection = zbus::Connection::session().await.unwrap();
        let probe = gnome::probe(&connection).await;
        assert_eq!(probe, Probe::missing(MissingReason::ReadFailed));
    });
}

/// Start `gnome::track` on its own thread; every report arrives on the returned channel.
fn start_tracker() -> (
    zbus::Connection,
    mpsc::Receiver<Probe>,
    thread::JoinHandle<()>,
) {
    let (tx, rx) = mpsc::channel();
    let connection = zbus::block_on(zbus::Connection::session()).unwrap();
    let tracker_connection = connection.clone();
    let tracker = thread::spawn(move || {
        zbus::block_on(gnome::track(&tracker_connection, move |probe| {
            let _ = tx.send(probe);
        }))
        .unwrap();
    });
    (connection, rx, tracker)
}

fn next_report(rx: &mpsc::Receiver<Probe>, what: &str) -> Probe {
    rx.recv_timeout(Duration::from_secs(2))
        .unwrap_or_else(|_| panic!("no report within 2 s: {what}"))
}

#[test]
fn tracked_state_follows_an_upgrade_from_an_incompatible_protocol() {
    assert_private_bus();
    let _guard = bus_lock();

    let old = zbus::block_on(fake_bridge(99, true));
    let (connection, rx, tracker) = start_tracker();
    assert_eq!(
        next_report(&rx, "initial probe").state,
        BridgeState::Incompatible { protocol: 99 }
    );

    // The extension updates: the old one goes away, the new one appears at protocol 1. A cached
    // proxy would keep reporting 99 here (TASK-0.3.1's trap).
    zbus::block_on(old.close()).unwrap();
    assert_eq!(
        next_report(&rx, "old extension gone").state,
        BridgeState::Missing
    );
    let _new = zbus::block_on(fake_bridge(1, true));
    assert_eq!(
        next_report(&rx, "new extension at protocol 1").state,
        BridgeState::Ok {
            protocol: 1,
            shell_version: "50.1".to_string(),
        }
    );

    zbus::block_on(connection.close()).unwrap();
    tracker.join().unwrap();
}

#[test]
fn tracked_state_moves_missing_to_ok_within_two_seconds() {
    assert_private_bus();
    let _guard = bus_lock();

    // The double is ready before the tracker starts, so only `RequestName` follows the first
    // report. This narrows, but does not reliably hit, a subscribe-after-probe race (0/10 on the
    // old order); `gnome::track` subscribing first is what closes it.
    let double = zbus::block_on(async {
        let connection = zbus::Connection::session().await.unwrap();
        connection
            .object_server()
            .at(
                gnome::BRIDGE_OBJECT_PATH,
                FakeBridge {
                    protocol: 1,
                    shell_version: "50.1",
                },
            )
            .await
            .unwrap();
        connection
    });
    let (tx, rx) = mpsc::channel();
    let connection = zbus::block_on(zbus::Connection::session()).unwrap();
    let tracker_connection = connection.clone();
    let tracker = thread::spawn(move || {
        zbus::block_on(gnome::track(&tracker_connection, move |probe| {
            let _ = tx.send(probe);
        }))
        .unwrap();
    });

    let first = rx
        .recv_timeout(Duration::from_secs(2))
        .expect("initial probe report");
    assert_eq!(first, Probe::missing(MissingReason::NoOwner));

    // The extension appears at protocol 1 as the Shell's own connection.
    zbus::block_on(claim_as_shell(&double));
    let second = rx
        .recv_timeout(Duration::from_secs(2))
        .expect("Missing → Ok within 2 s of the name appearing");
    assert_eq!(
        second.state,
        BridgeState::Ok {
            protocol: 1,
            shell_version: "50.1".to_string(),
        }
    );

    // The extension is disabled: its connection drops the names, and the state goes back to Missing.
    zbus::block_on(double.close()).unwrap();
    let third = rx
        .recv_timeout(Duration::from_secs(2))
        .expect("Ok → Missing within 2 s of the name going away");
    assert_eq!(third, Probe::missing(MissingReason::NoOwner));

    // Closing the connection ends the NameOwnerChanged stream, so the tracker thread returns.
    zbus::block_on(connection.close()).unwrap();
    tracker.join().unwrap();
}
