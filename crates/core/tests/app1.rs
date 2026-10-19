//! `App1` service integration test on the private session bus (TASK-0.1.4, TASK-2.3.3).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use zbus::zvariant::{OwnedValue, Value};

use linuxxy_core::app1::{BUS_NAME, OBJECT_PATH};

const IFACE: &str = linuxxy_core::app1::INTERFACE;

#[test]
fn version_and_toggle_popup_are_served() {
    common::assert_private_bus();

    zbus::block_on(async {
        let toggle_count = Arc::new(AtomicUsize::new(0));
        let count_clone = toggle_count.clone();

        let server = zbus::Connection::session().await.unwrap();
        linuxxy_core::app1::serve(&server, move || {
            count_clone.fetch_add(1, Ordering::SeqCst);
        })
        .await
        .unwrap();
        let client = zbus::Connection::session().await.unwrap();

        // The health check and the CLI read Version through Properties.Get.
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
        let version = String::try_from(&Value::from(value)).unwrap();
        assert_eq!(version, env!("CARGO_PKG_VERSION"));

        // TogglePopup called on the private bus runs the handler exactly once per call
        assert_eq!(toggle_count.load(Ordering::SeqCst), 0);
        client
            .call_method(Some(BUS_NAME), OBJECT_PATH, Some(IFACE), "TogglePopup", &())
            .await
            .unwrap();
        assert_eq!(toggle_count.load(Ordering::SeqCst), 1);
        client
            .call_method(Some(BUS_NAME), OBJECT_PATH, Some(IFACE), "TogglePopup", &())
            .await
            .unwrap();
        assert_eq!(toggle_count.load(Ordering::SeqCst), 2);

        // Introspection exposes Version and TogglePopup and nothing else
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
        assert!(app1.contains("property name=\"Version\""));
        assert!(app1.contains("method name=\"TogglePopup\""));
        assert_eq!(app1.matches("<method").count(), 1);
        assert_eq!(app1.matches("<property").count(), 1);

        // A second serve() while the name is owned fails: ownership is the single-instance guard.
        let third = zbus::Connection::session().await.unwrap();
        assert!(matches!(
            linuxxy_core::app1::serve(&third, || ()).await,
            Err(zbus::Error::NameTaken)
        ));
    });
}
