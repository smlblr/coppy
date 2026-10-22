//! `linuxxy` CLI through the real binary (TASK-3.1.3): stdout rules that an in-process test
//! cannot capture. The bus is the private `dbus-run-session` one verify.sh provides.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use linuxxy_core::app1::{App1Error, App1Future, App1Handler, ItemView};
use std::process::Command;

struct TestApp;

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
        Box::pin(async move { Ok(format!("item {number}")) })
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
        .output()
        .unwrap()
}

#[test]
fn the_cli_answers_every_documented_form() {
    assert!(
        std::env::var("DBUS_SESSION_BUS_ADDRESS").is_ok(),
        "run under dbus-run-session"
    );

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
}
