//! The start-the-app helper for TASK-3.1.3's integration tests (built only with `--features
//! test-app`): claims the app's name and answers a minimal `App1`, so the CLI's spawn path can be
//! exercised without a display.
#![allow(clippy::unwrap_used)]

use coppy_core::app1::{App1Error, App1Future, App1Handler, ItemView};

struct Empty;

impl App1Handler for Empty {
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
    // Started by a bus daemon or by a test: it ends with that parent, so a test that gives up early
    // leaves no process behind.
    let parent = std::os::unix::process::parent_id();
    std::thread::spawn(move || {
        while std::os::unix::process::parent_id() == parent {
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        std::process::exit(0);
    });
    zbus::block_on(async {
        let connection = zbus::Connection::session().await.unwrap();
        coppy_core::app1::serve(&connection, || (), Empty)
            .await
            .unwrap();
        std::future::pending::<()>().await;
    });
}
