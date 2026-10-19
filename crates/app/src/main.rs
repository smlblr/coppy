mod application;
mod capture_settings;
#[cfg(test)]
mod capture_tests;
mod popup;
mod settings;
#[cfg(test)]
mod stylesheet_rules;

use std::io::IsTerminal;
use std::process::ExitCode;
use std::time::Duration;

use futures_lite::future;
use gettextrs::{LocaleCategory, bind_textdomain_codeset, setlocale, textdomain};
use gtk4::{gio, glib};

use application::LinuxxyApp;

pub const ALREADY_RUNNING_MSG: &str = "Linuxxy is already running";
pub const NAME_HELD_MSG: &str = "io.github.smlblr.Linuxxy is held by another process";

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

async fn start_bus() -> StartupOutcome<(zbus::Connection, async_channel::Receiver<()>)> {
    let connection = match zbus::Connection::session().await {
        Ok(connection) => connection,
        Err(err) => return StartupOutcome::BusError(err.to_string()),
    };
    let (on_toggle, toggle_rx) = toggle_channel();
    match startup_outcome(linuxxy_core::app1::serve(&connection, on_toggle).await) {
        StartupOutcome::Run(()) => StartupOutcome::Run((connection, toggle_rx)),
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
        Some(linuxxy_core::app1::BUS_NAME),
        linuxxy_core::app1::OBJECT_PATH,
        Some(linuxxy_core::app1::INTERFACE),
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
/// successful read is "not a Linuxxy".
async fn owner_serves_app1(connection: &zbus::Connection) -> bool {
    let read = connection.call_method(
        Some(linuxxy_core::app1::BUS_NAME),
        linuxxy_core::app1::OBJECT_PATH,
        Some("org.freedesktop.DBus.Properties"),
        "Get",
        &(linuxxy_core::app1::INTERFACE, "Version"),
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
    let _ = textdomain("linuxxy");
    let _ = bind_textdomain_codeset("linuxxy", "UTF-8");
}

fn init_logging() {
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;

    // Debug builds log to stderr so `cargo run` shows the bridge state live; the systemd journal
    // (tracing-journald, PROJECT-PLAN §3.2) joins with syslog identifier `linuxxy`.
    // No colour when stderr is a file: check-bridge.sh greps these lines verbatim.
    let env_filter = tracing_subscriber::EnvFilter::builder()
        .with_default_directive(tracing_subscriber::filter::LevelFilter::INFO.into())
        .from_env_lossy();

    let fmt_layer = tracing_subscriber::fmt::layer()
        .with_ansi(std::io::stderr().is_terminal())
        .with_writer(std::io::stderr);

    let journald_layer = match tracing_journald::layer() {
        Ok(layer) => Some(layer.with_syslog_identifier("linuxxy".to_string())),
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
    init_gettext();
    init_logging();

    let (connection, toggle_rx) = match glib::MainContext::default().block_on(start_bus()) {
        StartupOutcome::Run((connection, toggle_rx)) => (connection, Some(toggle_rx)),
        StartupOutcome::AlreadyRunning(msg) => {
            if let Ok(connection) =
                glib::MainContext::default().block_on(zbus::Connection::session())
            {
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

    if let Err(err) = gio::resources_register_include!("linuxxy.gresource") {
        eprintln!("{err}");
        return ExitCode::FAILURE;
    }

    let app = LinuxxyApp::new(connection, toggle_rx);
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

    use super::{ALREADY_RUNNING_MSG, StartupOutcome, startup_outcome};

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
        gtk4::gio::resources_register_include!("linuxxy.gresource").expect("register gresource");
        for file in ["style.css", "style-dark.css"] {
            let path = format!("/io/github/smlblr/Linuxxy/{file}");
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
