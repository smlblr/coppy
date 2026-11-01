//! `coppy` CLI integration tests (TASK-3.1.3): every exit code against a test `App1` on the
//! private session bus. Stdout content is asserted by `crates/app/tests/cli.rs`, which runs the
//! real binary (an in-process test cannot capture `println!` without `unsafe`).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::ffi::OsString;
use std::sync::{Arc, Mutex, MutexGuard};

/// One private bus, one app name: the tests take turns like separate machines would.
static BUS_LOCK: Mutex<()> = Mutex::new(());

fn bus_lock() -> MutexGuard<'static, ()> {
    BUS_LOCK.lock().unwrap_or_else(|error| error.into_inner())
}

/// TASK-3.1.3-R1: a bus test run from a desktop terminal would call the user's own Coppy (one
/// `delete 1` loses their newest item), so every bus test proves the bus is the private one
/// `dbus-run-session` starts before its first call — the guard of `crates/core/tests/common`.
/// Whether the session bus can start Coppy from a service file, as it can once the package is installed.
#[cfg(feature = "test-app")]
fn installed_app_is_activatable() -> bool {
    zbus::block_on(async {
        let connection = zbus::Connection::session().await.expect("session bus");
        let dbus = zbus::fdo::DBusProxy::new(&connection)
            .await
            .expect("bus proxy");
        dbus.list_activatable_names().await.is_ok_and(|names| {
            names
                .iter()
                .any(|name| name.as_str() == coppy_core::app1::BUS_NAME)
        })
    })
}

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
        std::fs::read_to_string(format!("/proc/{ppid}/comm"))
            .map(|comm| comm.trim_end().to_string())
            .expect("read /proc/<ppid>/comm of the bus daemon's parent")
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

use coppy_cli::{CliEnv, dispatch};
use coppy_core::app1::{App1Error, App1Future, App1Handler, ItemView};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Normal,
    TooLarge,
    BridgeUnavailable,
    Internal,
}

struct TestApp {
    mode: Arc<Mutex<Mode>>,
    /// The last `paste` and `all` arguments the CLI sent (TASK-3.1.3-R1).
    sent: Arc<Mutex<Sent>>,
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
struct Sent {
    paste: Option<bool>,
    all: Option<bool>,
}

fn text_view() -> ItemView {
    ItemView {
        title: "hello".to_string(),
        application: Some("org.gnome.TextEditor".to_string()),
        first_copied_at: 1_729_605_787_123,
        last_copied_at: 1_729_605_787_123,
        number_of_copies: 1,
        pin: None,
        types: vec!["text/plain;charset=utf-8".to_string()],
        text: Some("hello".to_string()),
    }
}

fn image_view() -> ItemView {
    ItemView {
        title: "Image · 2×2".to_string(),
        application: None,
        first_copied_at: 0,
        last_copied_at: 0,
        number_of_copies: 1,
        pin: None,
        types: vec!["image/png".to_string()],
        text: None,
    }
}

impl App1Handler for TestApp {
    fn get(&self, number: u32, _selected: bool) -> App1Future<ItemView> {
        let mode = *self.mode.lock().unwrap();
        Box::pin(async move {
            match mode {
                Mode::Internal => Err(App1Error::ZBus(zbus::Error::Failure("boom".to_string()))),
                _ => match number {
                    1 => Ok(text_view()),
                    2 => Ok(image_view()),
                    other => Err(App1Error::NotFound(format!("No item {other}"))),
                },
            }
        })
    }

    fn select(&self, number: u32, paste: bool) -> App1Future<String> {
        self.sent.lock().unwrap().paste = Some(paste);
        let mode = *self.mode.lock().unwrap();
        Box::pin(async move {
            match mode {
                Mode::TooLarge => Err(App1Error::TooLarge("over 1 MiB".to_string())),
                Mode::BridgeUnavailable => {
                    Err(App1Error::BridgeUnavailable("no bridge".to_string()))
                }
                _ if number == 1 => Ok("hello".to_string()),
                _ => Err(App1Error::NotFound(format!("No item {number}"))),
            }
        })
    }

    fn read_content(
        &self,
        number: u32,
        mime_type: String,
        mut file: std::fs::File,
    ) -> App1Future<u64> {
        Box::pin(async move {
            if number == 2 && mime_type == "image/png" {
                use std::io::Write;
                let bytes = vec![7u8; 8];
                file.write_all(&bytes)
                    .map_err(|_| App1Error::ZBus(zbus::Error::Failure("write".to_string())))?;
                return Ok(bytes.len() as u64);
            }
            if number == 1 && mime_type.starts_with("text/plain") {
                return Ok(0);
            }
            Err(App1Error::NoSuchType(format!("no type {mime_type}")))
        })
    }

    fn delete(&self, number: u32) -> App1Future<()> {
        Box::pin(async move {
            if number == 1 {
                Ok(())
            } else {
                Err(App1Error::NotFound(format!("No item {number}")))
            }
        })
    }

    fn clear(&self, all: bool) -> App1Future<()> {
        self.sent.lock().unwrap().all = Some(all);
        Box::pin(async { Ok(()) })
    }
}

fn env_none() -> CliEnv {
    CliEnv {
        suppress_clear_alert: || None,
        cli_paste: || None,
        current_exe: || Some(std::path::PathBuf::from("/bin/false")),
    }
}

fn env_false() -> CliEnv {
    CliEnv {
        suppress_clear_alert: || Some(false),
        cli_paste: || None,
        current_exe: || Some(std::path::PathBuf::from("/bin/false")),
    }
}

fn env_true() -> CliEnv {
    CliEnv {
        suppress_clear_alert: || Some(true),
        cli_paste: || None,
        current_exe: || Some(std::path::PathBuf::from("/bin/false")),
    }
}

fn run(args: &[&str], env: &CliEnv) -> u8 {
    let words: Vec<OsString> = args.iter().map(OsString::from).collect();
    match dispatch(words, *env) {
        None => panic!("no subcommand for {args:?}"),
        Some(code) => code.exit_value(),
    }
}

/// `ExitCode` exposes no getter; its `Debug` prints `ExitCode(unix_exit_status(N))` and the CLI
/// only ever sets 0..=6.
trait ExitCodeValue {
    fn exit_value(self) -> u8;
}

impl ExitCodeValue for std::process::ExitCode {
    fn exit_value(self) -> u8 {
        let text = format!("{self:?}");
        text.chars()
            .filter(|ch| ch.is_ascii_digit())
            .collect::<String>()
            .parse()
            .unwrap_or(7)
    }
}

#[test]
fn every_exit_code_comes_from_the_documented_error_name() {
    assert_private_bus();
    let _lock = bus_lock();

    let mode = Arc::new(Mutex::new(Mode::Normal));
    let server_mode = mode.clone();
    let sent = Arc::new(Mutex::new(Sent::default()));
    let server_sent = sent.clone();
    // The connection must outlive the block: dropping it releases the name (exit 2 afterwards).
    let server = zbus::block_on(async {
        let server = zbus::Connection::session().await.unwrap();
        coppy_core::app1::serve(
            &server,
            || (),
            TestApp {
                mode: server_mode,
                sent: server_sent,
            },
        )
        .await
        .unwrap();
        server
    });

    // 0: the successful forms.
    assert_eq!(run(&["toggle"], &env_none()), 0);
    assert_eq!(run(&["get"], &env_none()), 0);
    assert_eq!(run(&["get", "2"], &env_none()), 0);
    assert_eq!(run(&["get", "2", "--mime", "image/png"], &env_none()), 0);
    assert_eq!(run(&["get", "1", "--json"], &env_none()), 0);
    assert_eq!(run(&["select", "1"], &env_none()), 0);
    assert_eq!(sent.lock().unwrap().paste, Some(false), "select 1");
    assert_eq!(run(&["select", "1", "--paste"], &env_none()), 0);
    assert_eq!(sent.lock().unwrap().paste, Some(true), "select 1 --paste");
    assert_eq!(run(&["delete", "1"], &env_none()), 0);
    assert_eq!(run(&["clear", "--all", "--yes"], &env_none()), 0);
    assert_eq!(sent.lock().unwrap().all, Some(true), "clear --all --yes");
    assert_eq!(run(&["clear", "--yes"], &env_none()), 0);
    assert_eq!(sent.lock().unwrap().all, Some(false), "clear --yes");
    assert_eq!(run(&["clear"], &env_true()), 0);
    assert_eq!(run(&["--version"], &env_none()), 0);
    assert_eq!(run(&["--help"], &env_none()), 0);

    // 1: usage errors.
    for words in [
        &["--bogus"][..],
        &["select"][..],
        &["select", "x"][..],
        &["delete", "1", "2"][..],
        &["get", "--json", "--mime", "text/plain"][..],
        &["clear", "--yes", "--yes"][..],
    ] {
        assert_eq!(run(words, &env_none()), 1, "{words:?}");
    }

    // 3: no such item, no such type.
    assert_eq!(run(&["get", "0"], &env_none()), 3);
    assert_eq!(run(&["get", "99"], &env_none()), 3);
    assert_eq!(run(&["delete", "99"], &env_none()), 3);
    assert_eq!(run(&["get", "1", "--mime", "image/png"], &env_none()), 3);

    // 4: the bridge, and the no-focus payload cap.
    *mode.lock().unwrap() = Mode::TooLarge;
    assert_eq!(run(&["select", "1"], &env_none()), 4);
    *mode.lock().unwrap() = Mode::BridgeUnavailable;
    assert_eq!(run(&["select", "1"], &env_none()), 4);

    // 5: anything else (the zbus fallback).
    *mode.lock().unwrap() = Mode::Internal;
    assert_eq!(run(&["get", "1"], &env_none()), 5);
    *mode.lock().unwrap() = Mode::Normal;

    // 6: confirmation required.
    assert_eq!(run(&["clear"], &env_none()), 6);
    assert_eq!(run(&["clear"], &env_false()), 6);

    // 2 (a spawn that fails) is `activation.rs`: on this shared bus an installed package's service file
    // would start the installed app instead (DR-53).
    drop(server);
}

#[cfg(feature = "test-app")]
#[test]
fn the_spawn_path_runs_the_command_when_the_helper_claims_the_name() {
    assert_private_bus();
    if installed_app_is_activatable() {
        eprintln!(
            "skipped: an installed package's service file would start the installed app, not the helper (DR-53)"
        );
        return;
    }
    let _lock = bus_lock();
    static HELPER: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    fn helper_exe() -> Option<std::path::PathBuf> {
        HELPER.get().cloned()
    }
    HELPER
        .set(std::path::PathBuf::from(env!("CARGO_BIN_EXE_cli-test-app")))
        .ok();
    let env = CliEnv {
        suppress_clear_alert: || None,
        cli_paste: || None,
        current_exe: helper_exe,
    };
    // No App1 is served: the CLI spawns the helper, waits for the name, then runs the command.
    // `delete 1` against the helper's empty history answers NotFound (3) — the point is that the
    // command RAN (no 2).
    let code = run(&["delete", "1"], &env);
    // The CLI spawned the helper, so the test holds no `Child`: the bus names the PID that claimed
    // the app name, and only that PID is ended — a pattern would hit other checkouts' helpers.
    let helper = zbus::block_on(async {
        let connection = zbus::Connection::session().await.unwrap();
        let dbus = zbus::fdo::DBusProxy::new(&connection).await.unwrap();
        dbus.get_connection_unix_process_id(coppy_core::app1::BUS_NAME.try_into().unwrap())
            .await
            .unwrap()
    });
    let _helper_guard = HelperGuard::new(helper);
    let exe = std::fs::read_link(format!("/proc/{helper}/exe")).unwrap();
    assert_eq!(
        exe,
        std::path::PathBuf::from(env!("CARGO_BIN_EXE_cli-test-app")),
        "the app name is owned by something other than the spawned helper"
    );
    assert_eq!(code, 3);
}

/// TASK-3.1.3-R2: the spawned helper must end even when an assertion above panics, and `kill`
/// must not be resolved through the inherited `PATH`.
#[cfg(feature = "test-app")]
struct HelperGuard(Option<rustix::process::Pid>);

#[cfg(feature = "test-app")]
impl HelperGuard {
    fn new(pid: u32) -> Self {
        Self(rustix::process::Pid::from_raw(pid as i32))
    }
}

#[cfg(feature = "test-app")]
impl Drop for HelperGuard {
    fn drop(&mut self) {
        if let Some(pid) = self.0 {
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
        }
    }
}
