mod application;
mod settings;
#[cfg(test)]
mod stylesheet_rules;

use std::process::ExitCode;

use gettextrs::{LocaleCategory, bind_textdomain_codeset, setlocale, textdomain};
use gtk4::{gio, glib};

use application::LinuxxyApp;

pub const ALREADY_RUNNING_MSG: &str = "Linuxxy is already running";

#[derive(Debug, PartialEq, Eq)]
pub enum StartupOutcome<T> {
    Run(T),
    AlreadyRunning(&'static str),
    BusError(String),
}

pub fn startup_outcome<T>(result: zbus::Result<T>) -> StartupOutcome<T> {
    match result {
        Ok(value) => StartupOutcome::Run(value),
        Err(zbus::Error::NameTaken) => StartupOutcome::AlreadyRunning(ALREADY_RUNNING_MSG),
        Err(err) => StartupOutcome::BusError(err.to_string()),
    }
}

async fn serve_bus() -> zbus::Result<zbus::Connection> {
    let connection = zbus::Connection::session().await?;
    linuxxy_core::app1::serve(&connection).await?;
    Ok(connection)
}

// setlocale reads the environment unsynchronised (RUSTSEC-2026-0244): call it before any thread starts.
fn init_gettext() {
    setlocale(LocaleCategory::LcAll, "");
    let _ = textdomain("linuxxy");
    let _ = bind_textdomain_codeset("linuxxy", "UTF-8");
}

fn main() -> ExitCode {
    init_gettext();

    let serve_result = glib::MainContext::default().block_on(serve_bus());
    let connection = match startup_outcome(serve_result) {
        StartupOutcome::Run(conn) => conn,
        StartupOutcome::AlreadyRunning(msg) => {
            eprintln!("{msg}");
            return ExitCode::SUCCESS;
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

    let app = LinuxxyApp::new(connection);
    if app.run() == glib::ExitCode::SUCCESS {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

#[cfg(test)]
mod tests {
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
