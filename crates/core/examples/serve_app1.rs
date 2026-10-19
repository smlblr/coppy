//! Reference `App1` server: serves the interface and waits forever. Doubles as the mirror of what
//! the app binary does in TASK-0.2.1 (TASK-0.1.4 acceptance criterion 3).
#![allow(clippy::unwrap_used)]

fn main() {
    zbus::block_on(async {
        let connection = zbus::Connection::session().await.unwrap();
        linuxxy_core::app1::serve(&connection, || println!("TogglePopup called"))
            .await
            .unwrap();
        std::future::pending::<()>().await;
    });
}
