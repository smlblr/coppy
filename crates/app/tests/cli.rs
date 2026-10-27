//! `linuxxy` CLI through the real binary (TASK-3.1.3): stdout rules that an in-process test
//! cannot capture. The bus is the private `dbus-run-session` one verify.sh provides.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use linuxxy_core::app1::{App1Error, App1Future, App1Handler, ItemView};
use std::process::Command;

struct TestApp;

/// A title an attacker could plant: an OSC sequence that retitles the terminal (security LOW 6).
const HOSTILE_TITLE: &str = "a\x1b]0;x\x07b";

/// TASK-3.1.3-R1: the guard of `crates/core/tests/common` — the spawned CLI would otherwise
/// reach the user's own Linuxxy from a desktop terminal.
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
        let stat = std::fs::read_to_string(format!("/proc/{daemon}/stat")).unwrap();
        let ppid: u32 = stat
            .rsplit_once(')')
            .and_then(|(_, rest)| rest.split_whitespace().nth(1)?.parse().ok())
            .expect("read the bus daemon's parent from /proc/<pid>/stat");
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
        Box::pin(async move {
            match number {
                1 => Ok(text_view()),
                2 => Ok(image_view()),
                other => Err(App1Error::NotFound(format!("No item {other}"))),
            }
        })
    }

    fn select(&self, number: u32, _paste: bool) -> App1Future<String> {
        Box::pin(async move {
            Ok(match number {
                3 => HOSTILE_TITLE.to_string(),
                _ => format!("item {number}"),
            })
        })
    }

    fn read_content(
        &self,
        number: u32,
        mime_type: String,
        mut file: std::fs::File,
    ) -> App1Future<u64> {
        Box::pin(async move {
            use std::io::Write;
            if number == 2 && mime_type == "image/png" {
                let bytes = vec![7u8; 3 * 1024 * 1024];
                file.write_all(&bytes)
                    .map_err(|_| App1Error::ZBus(zbus::Error::Failure("write".to_string())))?;
                return Ok(bytes.len() as u64);
            }
            Err(App1Error::NoSuchType(format!("no type {mime_type}")))
        })
    }

    fn delete(&self, _number: u32) -> App1Future<()> {
        Box::pin(async { Ok(()) })
    }

    fn clear(&self, _all: bool) -> App1Future<()> {
        Box::pin(async { Ok(()) })
    }
}

/// The served `App1` must answer while this test blocks on the child process, so the connection
/// is built once and kept alive for the whole test.
fn serve_test_app() -> zbus::Connection {
    let connection = zbus::block_on(zbus::Connection::session()).unwrap();
    zbus::block_on(async {
        linuxxy_core::app1::serve(&connection, || (), TestApp)
            .await
            .unwrap();
    });
    connection
}

fn run(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_linuxxy"))
        .args(args)
        .env("GSETTINGS_BACKEND", "memory")
        .output()
        .unwrap()
}

#[test]
fn the_cli_answers_every_documented_form() {
    assert_private_bus();

    // --version and --help answer before anything owns App1, and never start the app.
    let output = run(&["--version"]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(
        output.stdout,
        format!("linuxxy {}\n", env!("CARGO_PKG_VERSION")).as_bytes()
    );
    let output = run(&["--help"]);
    assert_eq!(output.status.code(), Some(0));
    let text = String::from_utf8(output.stdout).unwrap();
    for command in ["toggle", "get", "select", "delete", "clear"] {
        assert!(text.contains(command), "help misses {command}: {text}");
    }
    let connection = zbus::block_on(zbus::Connection::session()).unwrap();
    let has_owner = zbus::block_on(async {
        let dbus = zbus::fdo::DBusProxy::new(&connection).await.unwrap();
        dbus.name_has_owner(linuxxy_core::app1::BUS_NAME.try_into().unwrap())
            .await
            .unwrap()
    });
    assert!(!has_owner, "the CLI started the app for --version/--help");

    let _server = serve_test_app();

    // Plain text: the bytes themselves, no added newline.
    let output = run(&["get"]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(output.stdout, b"hello", "get must not add a newline");

    // No text: the title, newline-terminated.
    let output = run(&["get", "2"]);
    assert_eq!(output.stdout, "Image · 2×2\n".as_bytes());

    // --mime streams the raw bytes through ReadContent (3 MiB through the pipe).
    let output = run(&["get", "2", "--mime", "image/png"]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(output.stdout.len(), 3 * 1024 * 1024);
    assert!(output.stdout.iter().all(|byte| *byte == 7));

    // --json: one line, timestamps RFC 3339 UTC with milliseconds, absent keys null.
    let output = run(&["get", "1", "--json"]);
    let line = String::from_utf8(output.stdout).unwrap();
    assert!(line.starts_with(
        "{\"title\":\"hello\",\"application\":\"org.gnome.TextEditor\",\"first_copied_at\":\"2024-10-22T14:03:07.123Z\""
    ));
    assert!(line.contains("\"pin\":null"));
    assert!(!line.contains("\"text\""));

    // select prints the returned title and a newline.
    let output = run(&["select", "1"]);
    assert_eq!(output.stdout, b"item 1\n");
    assert!(
        output.stderr.is_empty(),
        "select without --paste says nothing"
    );

    // ADR-017: with `cli-paste` off (this build's schema default) --paste copies and says so.
    let output = run(&["select", "1", "--paste"]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(output.stdout, b"item 1\n");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("Pasting from the command line is off"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    // A pipe gets the title's bytes unchanged; a terminal gets no control characters.
    let output = run(&["select", "3"]);
    assert_eq!(output.stdout, format!("{HOSTILE_TITLE}\n").as_bytes());
    let output = Command::new("script")
        .args(["-qec"])
        .arg(format!("{} select 3", env!("CARGO_BIN_EXE_linuxxy")))
        .arg("/dev/null")
        .env("GSETTINGS_BACKEND", "memory")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    assert!(
        output.stdout.starts_with(b"a]0;xb"),
        "{:?}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(
        !output.stdout.contains(&0x1b),
        "an ESC reached the terminal"
    );
}
