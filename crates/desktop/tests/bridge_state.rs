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
    // The first report is `Missing`; its reason depends on the machine (the private bus will
    // activate the real `org.gnome.Shell.Extensions` helper, which answers `{}`).
    assert_eq!(first.state, BridgeState::Missing);
    assert!(first.reason.is_some());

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

// ---------- TASK-3.1.5: the extension states and the two actions ----------

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use zbus::zvariant::OwnedValue;

/// The GNOME 50 extension service (D-Bus-activatable in a real session): answers
/// `GetExtensionInfo` from a scripted state and records `EnableExtension`.
#[derive(Clone)]
struct FakeExtensions {
    state: Arc<Mutex<Option<f64>>>,
    enable_calls: Arc<Mutex<Vec<String>>>,
}

#[interface(name = "org.gnome.Shell.Extensions")]
impl FakeExtensions {
    fn get_extension_info(&self, uuid: String) -> HashMap<String, OwnedValue> {
        let state = *self.state.lock().unwrap();
        let Some(state) = state else {
            return HashMap::new();
        };
        let mut info = HashMap::new();
        info.insert(
            "uuid".to_string(),
            OwnedValue::from(zbus::zvariant::Str::from(uuid)),
        );
        info.insert("state".to_string(), OwnedValue::from(state));
        info
    }

    fn enable_extension(&self, uuid: String) -> bool {
        self.enable_calls.lock().unwrap().push(uuid);
        true
    }
}

/// A recording `org.gnome.SessionManager`: `Logout(mode)` only, which is the one call the banner's
/// *Log out now* makes.
#[derive(Clone, Default)]
struct FakeSessionManager {
    logout_modes: Arc<Mutex<Vec<u32>>>,
}

#[interface(name = "org.gnome.SessionManager")]
impl FakeSessionManager {
    fn logout(&self, mode: u32) {
        self.logout_modes.lock().unwrap().push(mode);
    }
}

async fn serve_name<T>(object: T, name: &str, path: &str) -> zbus::Connection
where
    T: zbus::object_server::Interface + Send + Sync + 'static,
{
    let connection = zbus::Connection::session().await.unwrap();
    connection.object_server().at(path, object).await.unwrap();
    connection
        .request_name(zbus::names::BusName::try_from(name.to_string()).unwrap())
        .await
        .unwrap();
    connection
}

#[test]
fn probe_reports_every_extension_state_from_the_service() {
    assert_private_bus();
    let _lock = bus_lock();
    zbus::block_on(async {
        let extensions = FakeExtensions {
            state: Arc::new(Mutex::new(None)),
            enable_calls: Arc::new(Mutex::new(Vec::new())),
        };
        let _service = serve_name(
            extensions.clone(),
            "org.gnome.Shell.Extensions",
            "/org/gnome/Shell/Extensions",
        )
        .await;

        let connection = zbus::Connection::session().await.unwrap();
        for (state, expected) in [
            (2.0, MissingReason::Disabled),
            (6.0, MissingReason::Disabled),
            (4.0, MissingReason::OutOfDate),
            (3.0, MissingReason::Error),
            // ACTIVE without a bridge owner is the extension between enable() steps.
            (1.0, MissingReason::NoOwner),
        ] {
            *extensions.state.lock().unwrap() = Some(state);
            let probe = gnome::probe(&connection).await;
            assert_eq!(probe.reason, Some(expected), "state {state}");
            assert_eq!(probe.state, BridgeState::Missing);
        }

        // `{}`: the shell does not know the UUID — installed-on-disk decides which reason.
        *extensions.state.lock().unwrap() = None;
        let probe = gnome::probe(&connection).await;
        assert!(
            matches!(
                probe.reason,
                Some(MissingReason::NotInstalled | MissingReason::NeedsLogout)
            ),
            "empty info answered {:?}",
            probe.reason
        );
    });
}

#[test]
fn the_two_actions_reach_the_shell_services_and_nothing_else_calls_them() {
    assert_private_bus();
    let _lock = bus_lock();
    zbus::block_on(async {
        let extensions = FakeExtensions {
            state: Arc::new(Mutex::new(Some(2.0))),
            enable_calls: Arc::new(Mutex::new(Vec::new())),
        };
        let _extensions = serve_name(
            extensions.clone(),
            "org.gnome.Shell.Extensions",
            "/org/gnome/Shell/Extensions",
        )
        .await;
        let session = FakeSessionManager::default();
        let _session = serve_name(
            session.clone(),
            "org.gnome.SessionManager",
            "/org/gnome/SessionManager",
        )
        .await;

        let connection = zbus::Connection::session().await.unwrap();
        // The probe path never enables or logs out: both lists stay empty after a probe.
        let _ = gnome::probe(&connection).await;
        assert!(extensions.enable_calls.lock().unwrap().is_empty());
        assert!(session.logout_modes.lock().unwrap().is_empty());

        assert!(gnome::enable_extension(&connection).await.unwrap());
        assert_eq!(
            extensions.enable_calls.lock().unwrap().as_slice(),
            [gnome::EXTENSION_UUID]
        );

        gnome::log_out(&connection).await.unwrap();
        // Mode 0: GNOME shows its own confirmation, never 1 or 2.
        assert_eq!(session.logout_modes.lock().unwrap().as_slice(), [0]);
    });
}

/// The directory rule's two roots, with the temp paths passed in (no env mutation).
#[test]
fn the_extension_directory_rule_reads_both_xdg_roots() {
    let temp = tempfile::tempdir().unwrap();
    let system: PathBuf = temp.path().join("system");
    std::fs::create_dir_all(
        system
            .join("gnome-shell/extensions")
            .join(gnome::EXTENSION_UUID),
    )
    .unwrap();
    assert!(linuxxy_desktop::gnome::extension_installed_for_test(
        None,
        system.to_str().unwrap()
    ));
    assert!(!linuxxy_desktop::gnome::extension_installed_for_test(
        None, ""
    ));
}

#[test]
fn an_extension_state_change_reprobes_and_reports_the_new_state() {
    assert_private_bus();
    let _lock = bus_lock();
    zbus::block_on(async {
        let extensions = FakeExtensions {
            state: Arc::new(Mutex::new(Some(2.0))),
            enable_calls: Arc::new(Mutex::new(Vec::new())),
        };
        let service = serve_name(
            extensions.clone(),
            "org.gnome.Shell.Extensions",
            "/org/gnome/Shell/Extensions",
        )
        .await;
        // The shell's own connection is the only sender the tracker believes: the fake holds both
        // names on one connection, as GNOME Shell does.
        service
            .request_name(zbus::names::BusName::try_from("org.gnome.Shell".to_string()).unwrap())
            .await
            .unwrap();

        let (tx, rx) = mpsc::channel();
        let tracker_connection = zbus::Connection::session().await.unwrap();
        let tracker = thread::spawn(move || {
            zbus::block_on(gnome::track(&tracker_connection, move |probe| {
                let _ = tx.send(probe);
            }))
            .unwrap();
        });

        let first = rx.recv_timeout(Duration::from_secs(2)).expect("initial");
        assert_eq!(first.reason, Some(MissingReason::Disabled));

        // The shell reports the extension enabled: the tracker re-probes on the signal alone.
        *extensions.state.lock().unwrap() = Some(1.0);
        service
            .emit_signal(
                None::<&str>,
                "/org/gnome/Shell/Extensions",
                "org.gnome.Shell.Extensions",
                "ExtensionStateChanged",
                &(gnome::EXTENSION_UUID, HashMap::<String, OwnedValue>::new()),
            )
            .await
            .unwrap();
        let second = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("after the change");
        assert_eq!(second.reason, Some(MissingReason::NoOwner));
        drop(tracker);
    });
}
