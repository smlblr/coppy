mod about;
mod app1_handler;
mod application;
mod autostart;
mod banner;
mod bridge_settle;
mod capture_settings;
#[cfg(test)]
mod capture_tests;
mod color_scheme;
#[cfg(feature = "kde")]
mod kde;
mod notify;
mod ocr_worker;
mod popup;
mod preferences;
mod session_end;
mod settings;
mod shortcut_row;
mod shortcuts;
#[cfg(test)]
mod stylesheet_rules;
mod timing;
mod tray;
mod welcome;

use std::io::IsTerminal;
use std::os::unix::ffi::OsStringExt;
use std::process::ExitCode;
use std::time::Duration;

use futures_lite::future;
use gettextrs::{LocaleCategory, bind_textdomain_codeset, bindtextdomain, setlocale, textdomain};
use gtk4::{gio, glib};

use application::CoppyApp;

#[cfg(feature = "kde")]
pub type KWinLink = coppy_desktop::kde::bridge::KWinLink;
/// Without the KDE backend there is never a link (§15 item 23).
#[cfg(not(feature = "kde"))]
pub type KWinLink = std::convert::Infallible;

pub const ALREADY_RUNNING_MSG: &str = "Coppy is already running";
pub const NAME_HELD_MSG: &str = "io.github.smlblr.Coppy is held by another process";

#[derive(Debug, PartialEq, Eq)]
pub enum StartupOutcome<T> {
    Run(T),
    AlreadyRunning(&'static str),
    NameHeld(&'static str),
    BusError(String),
}

pub fn startup_outcome<T>(result: zbus::Result<T>) -> StartupOutcome<T> {
    match result {
        Ok(value) => StartupOutcome::Run(value),
        Err(zbus::Error::NameTaken) => StartupOutcome::AlreadyRunning(ALREADY_RUNNING_MSG),
        Err(err) => StartupOutcome::BusError(err.to_string()),
    }
}

/// The `App1.TogglePopup` handler and the receiver the GTK side drains. The handler runs on
/// zbus's executor, which also carries the bridge's replies: it must never block, so toggles
/// coalesce (TASK-2.3.3-R1/R2).
pub fn toggle_channel() -> (
    impl Fn() + Send + Sync + 'static,
    async_channel::Receiver<()>,
) {
    let (toggle_tx, toggle_rx) = async_channel::bounded(1);
    let on_toggle = move || {
        let _ = toggle_tx.try_send(());
    };
    (on_toggle, toggle_rx)
}

/// zbus connects a unix socket on the `blocking` crate's pool, whose last idle thread then wakes
/// every 500 ms for the life of the process (§14 idle CPU); a socket connected here never starts
/// the pool (ADR-013).
async fn session_connection() -> zbus::Result<zbus::Connection> {
    match session_bus_path().and_then(|path| std::os::unix::net::UnixStream::connect(path).ok()) {
        Some(stream) => {
            zbus::connection::Builder::async_io_unix_stream(stream)
                .build()
                .await
        }
        None => zbus::Connection::session().await,
    }
}

/// The session bus socket from `DBUS_SESSION_BUS_ADDRESS` (`unix:path=`, %-escaped), or the
/// systemd user bus; anything else (abstract, tcp) is left to zbus.
fn session_bus_path() -> Option<std::path::PathBuf> {
    session_bus_path_from(
        std::env::var("DBUS_SESSION_BUS_ADDRESS").ok().as_deref(),
        std::env::var_os("XDG_RUNTIME_DIR").as_deref(),
    )
}

fn session_bus_path_from(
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
    while let Some((&b, tail)) = rest.split_first() {
        if b == b'%' && tail.len() >= 2 {
            let hex = std::str::from_utf8(&tail[..2]).ok()?;
            bytes.push(u8::from_str_radix(hex, 16).ok()?);
            rest = &tail[2..];
        } else {
            bytes.push(b);
            rest = tail;
        }
    }
    Some(std::path::PathBuf::from(std::ffi::OsString::from_vec(
        bytes,
    )))
}

/// Serves `KWinBridge1` in a KDE session. Before the bus name is requested: a press that activates
/// the app is delivered as soon as the name has an owner.
#[cfg(feature = "kde")]
async fn serve_kwin_bridge(connection: &zbus::Connection) -> Option<KWinLink> {
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    if coppy_desktop::desktop::is_gnome(&desktop) || !coppy_desktop::desktop::is_kde(&desktop) {
        return None;
    }
    match coppy_desktop::kde::bridge::serve(connection).await {
        Ok(link) => Some(link),
        Err(error) => {
            tracing::warn!("could not serve KWinBridge1: {error}");
            None
        }
    }
}

#[cfg(not(feature = "kde"))]
async fn serve_kwin_bridge(_connection: &zbus::Connection) -> Option<KWinLink> {
    None
}

struct Bus {
    connection: zbus::Connection,
    toggle_rx: async_channel::Receiver<()>,
    app1_rx: async_channel::Receiver<app1_handler::App1Request>,
    kwin_link: Option<KWinLink>,
}

async fn start_bus() -> StartupOutcome<Bus> {
    let connection = match session_connection().await {
        Ok(connection) => connection,
        Err(err) => return StartupOutcome::BusError(err.to_string()),
    };
    let kwin_link = serve_kwin_bridge(&connection).await;
    let (on_toggle, toggle_rx) = toggle_channel();
    let (app1_handler, app1_rx) = app1_handler::app1_channel();
    match startup_outcome(coppy_core::app1::serve(&connection, on_toggle, app1_handler).await) {
        StartupOutcome::Run(()) => StartupOutcome::Run(Bus {
            connection,
            toggle_rx,
            app1_rx,
            kwin_link,
        }),
        StartupOutcome::BusError(err) => StartupOutcome::BusError(err),
        // A taken name means "already running" only when the owner speaks App1. A squatter that
        // owns the name without serving App1 must fail visibly, not exit 0 as the second instance
        // (Phase-0.2 carry-over; ADR-005's "fails closed, visibly").
        StartupOutcome::AlreadyRunning(_) | StartupOutcome::NameHeld(_) => {
            if owner_serves_app1(&connection).await {
                StartupOutcome::AlreadyRunning(ALREADY_RUNNING_MSG)
            } else {
                StartupOutcome::NameHeld(NAME_HELD_MSG)
            }
        }
    }
}

/// Call `App1.TogglePopup` bounded by 2 seconds (§5.10 / TASK-2.3.3 Criterion 5).
async fn call_toggle_popup(connection: &zbus::Connection) {
    let call = connection.call_method(
        Some(coppy_core::app1::BUS_NAME),
        coppy_core::app1::OBJECT_PATH,
        Some(coppy_core::app1::INTERFACE),
        "TogglePopup",
        &(),
    );
    let _ = future::or(
        async {
            let _ = call.await;
        },
        async {
            glib::timeout_future(Duration::from_secs(2)).await;
        },
    )
    .await;
}

/// Read `App1.Version` from the current owner of the app's bus name through
/// `org.freedesktop.DBus.Properties.Get` (API-CONTRACT.md). The read is bounded: a process can own
/// the name without running an object server and then never answer — zbus only warns that method
/// calls are lost in that case — and a hang here would be an app that never starts. Anything but a
/// successful read is "not a Coppy".
async fn owner_serves_app1(connection: &zbus::Connection) -> bool {
    let read = connection.call_method(
        Some(coppy_core::app1::BUS_NAME),
        coppy_core::app1::OBJECT_PATH,
        Some("org.freedesktop.DBus.Properties"),
        "Get",
        &(coppy_core::app1::INTERFACE, "Version"),
    );
    future::or(async { read.await.is_ok() }, async {
        glib::timeout_future(Duration::from_secs(2)).await;
        false
    })
    .await
}

// setlocale reads the environment unsynchronised (RUSTSEC-2026-0244): call it before any thread starts.
fn init_gettext() {
    setlocale(LocaleCategory::LcAll, "");
    let directory =
        std::env::var_os("COPPY_LOCALEDIR").unwrap_or_else(|| "/usr/share/locale".into());
    let _ = bindtextdomain("coppy", directory);
    let _ = textdomain("coppy");
    let _ = bind_textdomain_codeset("coppy", "UTF-8");
}

/// A crash must not write the history in memory to a dump. One byte, not zero: the kernel ignores a
/// zero limit when `core_pattern` is a pipe, as Ubuntu's apport is, and dumps anyway (C-096).
fn refuse_core_dumps() {
    use rustix::process::{Resource, Rlimit, setrlimit};
    let limit = Rlimit {
        current: Some(1),
        maximum: Some(1),
    };
    if let Err(err) = setrlimit(Resource::Core, limit) {
        eprintln!("coppy: core dumps stay on: {err}");
    }
}

fn init_logging() {
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;

    // Debug builds log to stderr so `cargo run` shows the bridge state live; the systemd journal
    // (tracing-journald, PROJECT-PLAN §3.2) joins with syslog identifier `coppy`.
    // No colour when stderr is a file: check-bridge.sh greps these lines verbatim.
    let env_filter = tracing_subscriber::EnvFilter::builder()
        .with_default_directive(tracing_subscriber::filter::LevelFilter::INFO.into())
        .from_env_lossy();

    let fmt_layer = tracing_subscriber::fmt::layer()
        .with_ansi(std::io::stderr().is_terminal())
        .with_writer(std::io::stderr);

    let journald_layer = match tracing_journald::layer() {
        Ok(layer) => Some(layer.with_syslog_identifier("coppy".to_string())),
        Err(err) => {
            eprintln!("systemd journal not available, falling back to stderr: {err}");
            None
        }
    };

    tracing_subscriber::registry()
        .with(env_filter)
        .with(fmt_layer)
        .with(journald_layer)
        .init();
}

fn main() -> ExitCode {
    refuse_core_dumps();
    init_gettext();
    // ADR-003: the CLI path runs before logging, the bus and GTK, and `init_gettext` must run
    // before any thread starts (RUSTSEC-2026-0244). No subcommand falls through to today's app.
    let cli_env = coppy_cli::CliEnv {
        suppress_clear_alert: settings::suppress_clear_alert,
        cli_paste: settings::cli_paste,
        current_exe: || std::env::current_exe().ok(),
    };
    if let Some(code) = coppy_cli::dispatch(std::env::args_os().skip(1), cli_env) {
        return code;
    }
    init_logging();
    // A dialog presented without a parent gets a window outside the GtkApplication, named by the
    // program name: as `coppy` the dock cannot match it and shows a gear (TASK-3.3.1-R1).
    glib::set_prgname(Some(coppy_core::app1::BUS_NAME));

    let bus = match glib::MainContext::default().block_on(start_bus()) {
        StartupOutcome::Run(bus) => bus,
        StartupOutcome::AlreadyRunning(msg) => {
            if let Ok(connection) = glib::MainContext::default().block_on(session_connection()) {
                glib::MainContext::default().block_on(call_toggle_popup(&connection));
            }
            eprintln!("{msg}");
            return ExitCode::SUCCESS;
        }
        StartupOutcome::NameHeld(msg) => {
            eprintln!("{msg}");
            return ExitCode::FAILURE;
        }
        StartupOutcome::BusError(err) => {
            eprintln!("{err}");
            return ExitCode::FAILURE;
        }
    };

    if let Err(err) = gio::resources_register_include!("coppy.gresource") {
        eprintln!("{err}");
        return ExitCode::FAILURE;
    }

    let app = CoppyApp::new(bus.connection, Some(bus.toggle_rx));
    app.serve_app1(bus.app1_rx);
    app.set_kwin_link(bus.kwin_link);
    app.start_bridge_tracking();
    if app.run() == glib::ExitCode::SUCCESS {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]

    use super::{ALREADY_RUNNING_MSG, StartupOutcome, session_bus_path_from, startup_outcome};

    #[test]
    fn session_bus_path_reads_unix_path_addresses_only() {
        use std::ffi::OsStr;
        use std::path::PathBuf;
        let run = Some(OsStr::new("/run/user/1000"));
        assert_eq!(
            session_bus_path_from(Some("unix:path=/run/user/1000/bus,guid=ab12"), run),
            Some(PathBuf::from("/run/user/1000/bus"))
        );
        assert_eq!(
            session_bus_path_from(Some("tcp:host=x;unix:guid=1,path=/tmp/a%20b%2c"), None),
            Some(PathBuf::from("/tmp/a b,"))
        );
        assert_eq!(
            session_bus_path_from(Some("unix:abstract=/tmp/dbus-x"), run),
            None
        );
        assert_eq!(session_bus_path_from(Some("unix:path=/bad%zz"), run), None);
        assert_eq!(
            session_bus_path_from(None, run),
            Some(PathBuf::from("/run/user/1000/bus"))
        );
        assert_eq!(session_bus_path_from(None, None), None);
    }

    #[test]
    fn startup_outcome_served_runs() {
        assert_eq!(startup_outcome(Ok(42)), StartupOutcome::Run(42));
    }

    #[test]
    fn startup_outcome_name_taken_exits_cleanly() {
        assert_eq!(
            startup_outcome::<()>(Err(zbus::Error::NameTaken)),
            StartupOutcome::AlreadyRunning(ALREADY_RUNNING_MSG)
        );
    }

    #[test]
    fn stylesheets_are_bundled_under_the_app_id_base_path() {
        gtk4::gio::resources_register_include!("coppy.gresource").expect("register gresource");
        for file in ["style.css", "style-dark.css"] {
            let path = format!("/io/github/smlblr/Coppy/{file}");
            gtk4::gio::resources_lookup_data(&path, gtk4::gio::ResourceLookupFlags::NONE)
                .unwrap_or_else(|err| panic!("{path} missing from the bundle: {err}"));
        }
    }

    #[test]
    fn startup_outcome_other_error_fails() {
        let outcome = startup_outcome::<()>(Err(zbus::Error::Failure("boom".into())));
        assert_eq!(outcome, StartupOutcome::BusError("boom".into()));
    }
}
