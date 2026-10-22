//! Reference `App1` server: serves the interface and waits forever. Doubles as the mirror of what
//! the app binary does in TASK-0.2.1 (TASK-0.1.4 acceptance criterion 3).
#![allow(clippy::unwrap_used)]

use linuxxy_core::app1::{App1Error, App1Future, App1Handler, ItemView};

/// The reference server has no history: every item method answers `NotFound` (TASK-3.1.2).
struct NoHistory;

impl App1Handler for NoHistory {
    fn get(&self, number: u32, _selected: bool) -> App1Future<ItemView> {
        Box::pin(async move { Err(App1Error::NotFound(format!("No item {number}"))) })
    }

    fn select(&self, number: u32, _paste: bool) -> App1Future<String> {
        Box::pin(async move { Err(App1Error::NotFound(format!("No item {number}"))) })
    }

    fn read_content(
        &self,
        number: u32,
        _mime_type: String,
        _file: std::fs::File,
    ) -> App1Future<u64> {
        Box::pin(async move { Err(App1Error::NotFound(format!("No item {number}"))) })
    }

    fn delete(&self, number: u32) -> App1Future<()> {
        Box::pin(async move { Err(App1Error::NotFound(format!("No item {number}"))) })
    }

    fn clear(&self, _all: bool) -> App1Future<()> {
        Box::pin(async { Ok(()) })
    }
}

fn main() {
    zbus::block_on(async {
        let connection = zbus::Connection::session().await.unwrap();
        linuxxy_core::app1::serve(&connection, || println!("TogglePopup called"), NoHistory)
            .await
            .unwrap();
        std::future::pending::<()>().await;
    });
}
