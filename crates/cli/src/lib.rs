//! The `coppy` command line (TASK-3.1.3; PROJECT-PLAN §5.12, C-036, ADR-003): a thin client of
//! `App1` that the app binary dispatches to before logging, the bus or GTK. No GTK and no GLib
//! live in this crate.

mod args;
mod client;
mod output;

use std::collections::HashMap;
use std::ffi::OsString;
use std::io::{IsTerminal, Write};
use std::process::ExitCode;

use coppy_core::app1::{BUS_NAME, INTERFACE, OBJECT_PATH};
use zbus::zvariant::OwnedValue;

pub use args::USAGE;
pub use client::{
    CliEnv, Failure, call_with_start_on, failure, is_no_owner, session_bus_path_from,
    start_the_app, start_the_app_within,
};
pub use output::rfc3339_utc;

/// Runs one CLI invocation. `None` means "no subcommand": the app's own start-up path continues.
pub fn dispatch(args: impl IntoIterator<Item = OsString>, env: CliEnv) -> Option<ExitCode> {
    let args: Vec<OsString> = args.into_iter().collect();
    if args.is_empty() {
        return None;
    }
    let command = match args::parse(args) {
        Ok(command) => command,
        Err(usage) => {
            eprintln!("{usage}");
            return Some(ExitCode::from(1));
        }
    };
    match futures_lite::future::block_on(run(command, &env)) {
        Ok(()) => Some(ExitCode::SUCCESS),
        Err(failure) => {
            eprintln!(
                "{}",
                for_terminal(&failure.message, std::io::stderr().is_terminal())
            );
            Some(ExitCode::from(failure.exit))
        }
    }
}

async fn run(command: args::Command, env: &CliEnv) -> Result<(), Failure> {
    use gettextrs::gettext;
    match command {
        args::Command::Help => say(USAGE),
        args::Command::Version => say(format!("coppy {}", env!("CARGO_PKG_VERSION"))),
        args::Command::Toggle => client::call_with_start(env, "TogglePopup", &())
            .await
            .map(|_| ()),
        args::Command::Get { number, mime, json } => get(env, number, mime, json).await,
        args::Command::Select { number, paste } => {
            let reply = client::call_with_start(env, "Select", &(number, paste)).await?;
            let title: String = reply
                .body()
                .deserialize()
                .map_err(|_| Failure::new(5, gettext("The app answered an unexpected reply")))?;
            say(for_terminal(&title, std::io::stdout().is_terminal()))?;
            // ADR-017: the app copied without pasting; the CLI reads the same key it gated on.
            if paste && (env.cli_paste)() != Some(true) {
                eprintln!(
                    "{}",
                    gettext(
                        "Pasting from the command line is off — turn it on in Preferences → Advanced."
                    )
                );
            }
            Ok(())
        }
        args::Command::Delete { number } => client::call_with_start(env, "Delete", &(number,))
            .await
            .map(|_| ()),
        args::Command::Clear { all, yes } => {
            if !yes && (env.suppress_clear_alert)() != Some(true) {
                return Err(Failure::new(
                    6,
                    gettext("Clearing needs --yes (or \"Don't ask again\" in the Clear dialog)"),
                ));
            }
            client::call_with_start(env, "Clear", &(all,))
                .await
                .map(|_| ())
        }
    }
}

async fn get(env: &CliEnv, number: u32, mime: Option<String>, json: bool) -> Result<(), Failure> {
    use gettextrs::gettext;
    if let Some(mime_type) = mime {
        return stream_type(env, number, &mime_type).await;
    }
    let reply = client::call_with_start(env, "Get", &(number, false)).await?;
    let item: HashMap<String, OwnedValue> = reply
        .body()
        .deserialize()
        .map_err(|_| Failure::new(5, gettext("The app answered an unexpected reply")))?;
    if json {
        return say(output::json_line(&item));
    }
    match item
        .get("text")
        .and_then(|value| String::try_from(value.clone()).ok())
    {
        // A script piping `coppy get` must get the clipboard text itself: no added newline.
        Some(text) => {
            let mut stdout = std::io::stdout().lock();
            match stdout.write_all(text.as_bytes()) {
                Err(error) if error.kind() != std::io::ErrorKind::BrokenPipe => {
                    return Err(Failure::new(5, error.to_string()));
                }
                _ => {}
            }
        }
        None => {
            let title = item
                .get("title")
                .and_then(|value| String::try_from(value.clone()).ok())
                .unwrap_or_default();
            say(for_terminal(&title, std::io::stdout().is_terminal()))?;
        }
    }
    Ok(())
}

/// One line on stdout. A reader that went away (`coppy get | head -n 1`) is not a failure of ours:
/// `println!` would panic with exit 101, a code the CLI does not document (TASK-3.1.3-R3).
fn say(line: impl std::fmt::Display) -> Result<(), Failure> {
    match writeln!(std::io::stdout().lock(), "{line}") {
        Err(error) if error.kind() != std::io::ErrorKind::BrokenPipe => {
            Err(Failure::new(5, error.to_string()))
        }
        _ => Ok(()),
    }
}

/// Security LOW 6 (TASK-3.1.3-R1): a title or an app's error text is not trusted to drive the
/// terminal, so C0/C1 controls other than `\n` and `\t` go when the stream is a tty.
fn for_terminal(text: &str, terminal: bool) -> std::borrow::Cow<'_, str> {
    if !terminal {
        return text.into();
    }
    text.chars()
        .filter(|&ch| {
            (!ch.is_control() || matches!(ch, '\n' | '\t'))
                && !coppy_core::title::is_bidi_control(ch)
        })
        .collect::<String>()
        .into()
}

/// `get --mime TYPE`: `ReadContent` streams into a pipe drained from the first byte (the 64 KiB
/// buffer would otherwise stall the app's writer). A missing app is started once, like every call.
async fn stream_type(env: &CliEnv, number: u32, mime_type: &str) -> Result<(), Failure> {
    let connection = client::session_connection()
        .await
        .map_err(|error| Failure::new(2, format!("cannot reach the session bus: {error}")))?;
    let first = stream_once(&connection, number, mime_type).await;
    match first {
        Ok(()) => Ok(()),
        Err(error) if is_no_owner(&error) => {
            client::start_the_app(&connection, env).await?;
            stream_once(&connection, number, mime_type)
                .await
                .map_err(|error| failure(&error))
        }
        Err(error) => Err(failure(&error)),
    }
}

async fn stream_once(
    connection: &zbus::Connection,
    number: u32,
    mime_type: &str,
) -> Result<(), zbus::Error> {
    let (mut reader, writer) =
        std::io::pipe().map_err(|error| zbus::Error::Failure(format!("pipe: {error}")))?;
    let fd = zbus::zvariant::OwnedFd::from(std::os::fd::OwnedFd::from(writer));
    let drain = std::thread::spawn(move || {
        let mut stdout = std::io::stdout().lock();
        std::io::copy(&mut reader, &mut stdout)
    });
    let body = (number, mime_type.to_string(), fd);
    let reply = connection
        .call_method(
            Some(BUS_NAME),
            OBJECT_PATH,
            Some(INTERFACE),
            "ReadContent",
            &body,
        )
        .await?;
    // The write end must close before the drain can see EOF: it is ours until `body` drops.
    drop(body);
    let written: u64 = reply
        .body()
        .deserialize()
        .map_err(|error| zbus::Error::Failure(error.to_string()))?;
    let copied = drain
        .join()
        .map_err(|_| zbus::Error::Failure("the drain thread panicked".to_string()))?
        .map_err(|error| zbus::Error::Failure(error.to_string()))?;
    if copied != written {
        return Err(zbus::Error::Failure("the stream ended early".to_string()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::for_terminal;

    #[test]
    fn a_terminal_gets_no_control_characters_but_a_pipe_gets_the_text_unchanged() {
        let title = "a\x1b]0;x\x07b\u{9b}31mc\td\ne\x7f\u{202E}f";
        assert_eq!(for_terminal(title, true), "a]0;xb31mc\td\nef");
        assert_eq!(for_terminal(title, false), title);
    }
}
