//! `App1` service integration test on the private session bus (TASK-0.1.4).
#![allow(clippy::unwrap_used)]

mod common;

use zbus::zvariant::{OwnedValue, Value};

use linuxxy_core::app1::{BUS_NAME, OBJECT_PATH};

const IFACE: &str = "io.github.smlblr.Linuxxy.App1";

#[test]
fn version_is_served_and_no_methods_are_exported() {
    common::assert_private_bus();

    zbus::block_on(async {
        let server = zbus::Connection::session().await.unwrap();
        linuxxy_core::app1::serve(&server).await.unwrap();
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

        // Introspection exposes Version and no methods — a stub method would be a contract the
        // CLI would trust (API-CONTRACT.md).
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
        let start = xml
            .find("interface name=\"io.github.smlblr.Linuxxy.App1\"")
            .unwrap();
        let app1 = &xml[start..start + xml[start..].find("</interface>").unwrap()];
        assert!(app1.contains("property name=\"Version\""));
        assert!(!app1.contains("<method"));

        // A second serve() while the name is owned fails: ownership is the single-instance guard.
        let third = zbus::Connection::session().await.unwrap();
        assert!(matches!(
            linuxxy_core::app1::serve(&third).await,
            Err(zbus::Error::NameTaken)
        ));
    });
}
