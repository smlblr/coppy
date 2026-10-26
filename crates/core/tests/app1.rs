//! `App1` service integration test on the private session bus (TASK-0.1.4, TASK-2.3.3,
//! TASK-3.1.2). A scripted handler stands in for the app; every error is asserted by its
//! wire name, never by the Rust variant.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::fs::File;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use zbus::zvariant::{OwnedFd, OwnedValue};

use linuxxy_core::app1::{
    App1Error, App1Future, App1Handler, ItemView, resolve_number, validate_mime_type,
};
use linuxxy_core::app1::{BUS_NAME, OBJECT_PATH};

const IFACE: &str = linuxxy_core::app1::INTERFACE;
const NOT_FOUND: &str = "io.github.smlblr.Linuxxy.Error.NotFound";
const INVALID_ARGUMENT: &str = "io.github.smlblr.Linuxxy.Error.InvalidArgument";
const NO_SUCH_TYPE: &str = "io.github.smlblr.Linuxxy.Error.NoSuchType";

/// Two scripted items: 1 is a pinned text item with an application, 2 an unpinned image without.
struct TestHandler;

fn pinned_text() -> ItemView {
    ItemView {
        title: "hello world".to_string(),
        application: Some("org.gnome.TextEditor".to_string()),
        first_copied_at: 1_729_605_787_123,
        last_copied_at: 1_729_605_787_124,
        number_of_copies: 2,
        pin: Some("p".to_string()),
        types: vec!["text/plain;charset=utf-8".to_string()],
        text: Some("hello".to_string()),
    }
}

fn bare_image() -> ItemView {
    ItemView {
        title: "Image · 2×2".to_string(),
        application: None,
        first_copied_at: 1_729_605_787_125,
        last_copied_at: 1_729_605_787_125,
        number_of_copies: 1,
        pin: None,
        types: vec!["image/png".to_string()],
        text: None,
    }
}

impl App1Handler for TestHandler {
    fn get(&self, number: u32, selected: bool) -> App1Future<ItemView> {
        Box::pin(async move {
            let number = if selected { 1 } else { number };
            match resolve_number(number, 2)? {
                0 => Ok(pinned_text()),
                _ => Ok(bare_image()),
            }
        })
    }

    fn select(&self, number: u32, paste: bool) -> App1Future<String> {
        Box::pin(async move {
            let index = resolve_number(number, 2)?;
            Ok(format!("item-{}-paste={paste}", index + 1))
        })
    }

    fn read_content(&self, number: u32, mime_type: String, file: File) -> App1Future<u64> {
        Box::pin(async move {
            let index = resolve_number(number, 2)?;
            drop(file);
            let holds = index == 0 && mime_type.starts_with("text/plain");
            if !holds {
                return Err(App1Error::NoSuchType(format!(
                    "Item {number} has no type {mime_type}"
                )));
            }
            Ok(0)
        })
    }

    fn delete(&self, number: u32) -> App1Future<()> {
        Box::pin(async move {
            resolve_number(number, 2)?;
            Ok(())
        })
    }

    fn clear(&self, all: bool) -> App1Future<()> {
        Box::pin(async move {
            let _ = all;
            Ok(())
        })
    }
}

fn serve(
    server: &zbus::Connection,
    calls: Arc<AtomicUsize>,
) -> impl std::future::Future<Output = zbus::Result<()>> {
    let calls_for_toggle = calls.clone();
    linuxxy_core::app1::serve(
        server,
        move || {
            calls_for_toggle.fetch_add(1, Ordering::SeqCst);
        },
        TestHandler,
    )
}

/// The wire name of a failed call, never the Rust variant (the macro avoids a serde dependency).
macro_rules! error_name {
    ($client:expr, $method:expr, $body:expr) => {
        match $client
            .call_method(Some(BUS_NAME), OBJECT_PATH, Some(IFACE), $method, &$body)
            .await
        {
            Ok(_) => panic!("{} unexpectedly succeeded", $method),
            Err(zbus::Error::MethodError(name, _, _)) => name.to_string(),
            Err(other) => panic!("{} failed without a wire name: {}", $method, other),
        }
    };
}

fn owned_fd(path: &str) -> OwnedFd {
    let file = File::open(path).unwrap();
    OwnedFd::from(std::os::fd::OwnedFd::from(file))
}

/// A regular-file fd (the contract's writable file; `/dev/null` is a char device and refused).
fn file_fd() -> OwnedFd {
    let path = std::env::temp_dir().join("linuxxy-app1-read-content-fd");
    let file = File::create(&path).unwrap();
    OwnedFd::from(std::os::fd::OwnedFd::from(file))
}

/// The name is the single-instance guard, so the cases share one serve and one private bus.
#[test]
fn the_service_serves_the_contract() {
    common::assert_private_bus();

    zbus::block_on(async {
        let calls = Arc::new(AtomicUsize::new(0));
        let server = zbus::Connection::session().await.unwrap();
        serve(&server, calls.clone()).await.unwrap();
        let client = zbus::Connection::session().await.unwrap();
        version_toggle_and_members_are_served(&client, &calls).await;
        get_returns_the_contract_keys(&client).await;
        number_out_of_range_is_not_found(&client).await;
        read_content_validates_mime_and_fd(&client).await;
        second_serve_fails_rather_than_queueing().await;
    });
}

async fn version_toggle_and_members_are_served(
    client: &zbus::Connection,
    calls: &Arc<AtomicUsize>,
) {
    let reply = client
        .call_method(
            Some(BUS_NAME),
            OBJECT_PATH,
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &(IFACE, "Version"),
        )
        .await
        .unwrap();
    let value: OwnedValue = reply.body().deserialize().unwrap();
    assert_eq!(
        String::try_from(&zbus::zvariant::Value::from(value)).unwrap(),
        env!("CARGO_PKG_VERSION")
    );

    assert_eq!(calls.load(Ordering::SeqCst), 0);
    client
        .call_method(Some(BUS_NAME), OBJECT_PATH, Some(IFACE), "TogglePopup", &())
        .await
        .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // Introspection: the contract's member, argument names and types (API-CONTRACT).
    let xml: String = client
        .call_method(
            Some(BUS_NAME),
            OBJECT_PATH,
            Some("org.freedesktop.DBus.Introspectable"),
            "Introspect",
            &(),
        )
        .await
        .unwrap()
        .body()
        .deserialize()
        .unwrap();
    let start = xml.find(&format!("interface name=\"{IFACE}\"")).unwrap();
    let app1 = &xml[start..start + xml[start..].find("</interface>").unwrap()];
    for member in [
        "Version",
        "TogglePopup",
        "Get",
        "Select",
        "ReadContent",
        "Delete",
        "Clear",
    ] {
        assert!(
            app1.contains(&format!("name=\"{member}\"")),
            "missing {member}"
        );
    }
    assert_eq!(app1.matches("<method").count(), 6);
    assert_eq!(app1.matches("<property").count(), 1);
    assert!(app1.contains("<arg name=\"number\" type=\"u\" direction=\"in\"/>"));
    assert!(app1.contains("<arg name=\"selected\" type=\"b\" direction=\"in\"/>"));
    assert!(app1.contains("<arg name=\"item\" type=\"a{sv}\" direction=\"out\"/>"));
    assert!(app1.contains("<arg name=\"paste\" type=\"b\" direction=\"in\"/>"));
    assert!(app1.contains("<arg name=\"title\" type=\"s\" direction=\"out\"/>"));
    assert!(app1.contains("<arg name=\"mime_type\" type=\"s\" direction=\"in\"/>"));
    assert!(app1.contains("<arg name=\"fd\" type=\"h\" direction=\"in\"/>"));
    assert!(app1.contains("<arg name=\"written\" type=\"t\" direction=\"out\"/>"));
    assert!(app1.contains("<arg name=\"all\" type=\"b\" direction=\"in\"/>"));
}

/// A second serve() while the name is owned fails: ownership is the single-instance guard.
async fn second_serve_fails_rather_than_queueing() {
    let third = zbus::Connection::session().await.unwrap();
    assert!(matches!(
        linuxxy_core::app1::serve(&third, || (), TestHandler).await,
        Err(zbus::Error::NameTaken)
    ));
}

async fn get_returns_the_contract_keys(client: &zbus::Connection) {
    let pinned: std::collections::HashMap<String, OwnedValue> = client
        .call_method(
            Some(BUS_NAME),
            OBJECT_PATH,
            Some(IFACE),
            "Get",
            &(1u32, false),
        )
        .await
        .unwrap()
        .body()
        .deserialize()
        .unwrap();
    let mut keys: Vec<&str> = pinned.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec![
            "application",
            "first_copied_at",
            "last_copied_at",
            "number_of_copies",
            "pin",
            "text",
            "title",
            "types",
        ]
    );

    let image: std::collections::HashMap<String, OwnedValue> = client
        .call_method(
            Some(BUS_NAME),
            OBJECT_PATH,
            Some(IFACE),
            "Get",
            &(2u32, false),
        )
        .await
        .unwrap()
        .body()
        .deserialize()
        .unwrap();
    let mut keys: Vec<&str> = image.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec![
            "first_copied_at",
            "last_copied_at",
            "number_of_copies",
            "title",
            "types",
        ]
    );
}

async fn number_out_of_range_is_not_found(client: &zbus::Connection) {
    for number in [0u32, 3, u32::MAX] {
        assert_eq!(
            error_name!(client, "Get", &(number, false)),
            NOT_FOUND,
            "Get {number}"
        );
        assert_eq!(
            error_name!(client, "Select", &(number, false)),
            NOT_FOUND,
            "Select {number}"
        );
        assert_eq!(
            error_name!(client, "ReadContent", &(number, "text/plain", file_fd())),
            NOT_FOUND,
            "ReadContent {number}"
        );
        assert_eq!(
            error_name!(client, "Delete", &(number,)),
            NOT_FOUND,
            "Delete {number}"
        );
    }
}

async fn read_content_validates_mime_and_fd(client: &zbus::Connection) {
    let long_name = "x".repeat(256);
    for mime in ["", long_name.as_str(), "text/plain\n"] {
        assert_eq!(
            error_name!(client, "ReadContent", &(1u32, mime, file_fd())),
            INVALID_ARGUMENT,
            "mime {mime:?}"
        );
    }
    assert_eq!(
        error_name!(client, "ReadContent", &(1u32, "text/plain", owned_fd("."))),
        INVALID_ARGUMENT,
        "directory fd"
    );
    assert_eq!(
        error_name!(client, "ReadContent", &(1u32, "image/png", file_fd())),
        NO_SUCH_TYPE,
        "a type the item lacks"
    );
}

#[test]
fn mime_validation_lives_in_one_place() {
    assert!(validate_mime_type("text/plain;charset=utf-8").is_ok());
    assert!(validate_mime_type("image/png").is_ok());
    for bad in ["", &"x".repeat(256), "text/plain\n", "text plain"] {
        assert!(validate_mime_type(bad).is_err(), "{bad:?} accepted");
    }
}
