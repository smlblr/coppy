//! The CLI asks D-Bus activation before it spawns anything (TASK-4.2.3). Each test starts its own
//! bus daemon whose only service directory is a temp dir, so nothing here touches the session bus
//! or the user's service files; the activated helper inherits the daemon's environment, which
//! names that bus. The spawn branch needs the outer bus and is `cli.rs`'s spawn-path test.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use coppy_cli::{CliEnv, call_with_start_on, start_the_app, start_the_app_within};
use coppy_core::app1::BUS_NAME;

struct Daemon {
    child: Child,
    address: String,
    services: PathBuf,
    _dir: tempfile::TempDir,
}

impl Daemon {
    fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let services = dir.path().join("services");
        std::fs::create_dir(&services).unwrap();
        let socket = dir.path().join("bus");
        let address = format!("unix:path={}", socket.display());
        let config = dir.path().join("bus.conf");
        std::fs::write(
            &config,
            format!(
                "<busconfig><type>session</type><listen>{address}</listen><auth>EXTERNAL</auth>\
                 <servicedir>{}</servicedir><policy context=\"default\">\
                 <allow send_destination=\"*\" eavesdrop=\"true\"/><allow eavesdrop=\"true\"/>\
                 <allow own=\"*\"/></policy></busconfig>",
                services.display()
            ),
        )
        .unwrap();
        let mut child = Command::new("dbus-daemon")
            .arg(format!("--config-file={}", config.display()))
            .args(["--nofork", "--print-address"])
            .env("DBUS_SESSION_BUS_ADDRESS", &address)
            .env_remove("DBUS_STARTER_ADDRESS")
            .stdout(Stdio::piped())
            .spawn()
            .expect("dbus-daemon must be installed");
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        assert!(line.starts_with("unix:"), "the daemon printed {line:?}");
        Self {
            child,
            address,
            services,
            _dir: dir,
        }
    }

    fn service(&self, exec: &Path) {
        std::fs::write(
            self.services.join(format!("{BUS_NAME}.service")),
            format!(
                "[D-BUS Service]\nName={BUS_NAME}\nExec={}\n",
                exec.display()
            ),
        )
        .unwrap();
    }

    fn connect(&self) -> zbus::Connection {
        zbus::block_on(
            zbus::connection::Builder::address(self.address.as_str())
                .unwrap()
                .build(),
        )
        .unwrap()
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A `current_exe` that would fail the command if the spawn path ran.
fn no_spawn() -> Option<PathBuf> {
    Some(PathBuf::from("/nonexistent/coppy"))
}

fn env() -> CliEnv {
    CliEnv {
        suppress_clear_alert: || None,
        cli_paste: || None,
        current_exe: no_spawn,
    }
}

/// The activated helper outlives its daemon, so the test ends it by the PID the bus names.
#[cfg(feature = "test-app")]
struct HelperGuard(Option<rustix::process::Pid>);

#[cfg(feature = "test-app")]
impl Drop for HelperGuard {
    fn drop(&mut self) {
        if let Some(pid) = self.0 {
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
        }
    }
}

#[cfg(feature = "test-app")]
#[test]
fn activation_that_starts_the_service_is_enough_and_nothing_is_spawned() {
    let daemon = Daemon::start();
    daemon.service(Path::new(env!("CARGO_BIN_EXE_cli-test-app")));
    let connection = daemon.connect();
    let started = zbus::block_on(start_the_app(&connection, &env()));
    let pid = zbus::block_on(async {
        zbus::fdo::DBusProxy::new(&connection)
            .await
            .unwrap()
            .get_connection_unix_process_id(BUS_NAME.try_into().unwrap())
            .await
            .ok()
    });
    let _guard = HelperGuard(pid.and_then(|pid| rustix::process::Pid::from_raw(pid as i32)));
    assert!(started.is_ok(), "{started:?}");
    assert!(
        pid.is_some(),
        "the activated helper does not own the app's name"
    );
}

#[test]
fn an_activation_error_ends_the_command_with_its_name() {
    let daemon = Daemon::start();
    daemon.service(Path::new("/bin/false"));
    let connection = daemon.connect();
    let failure = zbus::block_on(start_the_app(&connection, &env())).unwrap_err();
    assert_eq!(failure.exit, 2);
    assert!(
        failure.message.contains("Spawn.ChildExited"),
        "the error's name is missing: {:?}",
        failure.message
    );
}

/// The whole command path, not `start_the_app` alone: the call itself used to start the service, and
/// the failure came back as exit 5 with a raw D-Bus error (found by the M4 test review).
#[test]
fn a_command_whose_service_fails_to_start_is_exit_2_not_5() {
    let daemon = Daemon::start();
    daemon.service(Path::new("/bin/false"));
    let connection = daemon.connect();
    let failure =
        zbus::block_on(call_with_start_on(&connection, &env(), "TogglePopup", &())).unwrap_err();
    assert_eq!(failure.exit, 2, "{failure:?}");
}

#[test]
fn without_a_service_file_the_spawn_path_runs_and_a_failed_spawn_is_exit_2() {
    let daemon = Daemon::start();
    let connection = daemon.connect();
    let started = std::time::Instant::now();
    let failure = zbus::block_on(start_the_app(&connection, &env())).unwrap_err();
    assert_eq!(failure.exit, 2);
    // The spawn of /nonexistent/coppy failed at once: had ServiceUnknown been taken for "asked", the
    // command would have waited its 5 s for an owner and said something else.
    assert_eq!(failure.message, "Coppy could not be started");
    assert!(started.elapsed() < std::time::Duration::from_secs(3));
}

#[test]
fn a_service_that_never_owns_the_name_ends_the_command_at_its_deadline() {
    let daemon = Daemon::start();
    let dir = tempfile::tempdir().unwrap();
    let never = dir.path().join("never.sh");
    std::fs::write(&never, "#!/bin/sh\nexec sleep 30\n").unwrap();
    std::fs::set_permissions(&never, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    daemon.service(&never);
    let connection = daemon.connect();
    let started = std::time::Instant::now();
    let failure = zbus::block_on(start_the_app_within(
        &connection,
        &env(),
        std::time::Duration::from_millis(300),
    ))
    .unwrap_err();
    assert_eq!(failure.exit, 2);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "took {:?}",
        started.elapsed()
    );
}
