//! The `App1` D-Bus service — the app's half of CONSTITUTION §14's health check
//! (TASK-0.1.4; PROJECT-PLAN §2.4, `Phase-0.1-Backend-Foundations/API-CONTRACT.md`).

use zbus::fdo::RequestNameFlags;
use zbus::interface;

/// The app's well-known bus name; owning it is Linuxxy's single-instance mechanism, so the GTK
/// application runs `NON_UNIQUE` and zbus holds the name (PHASE-0.1-PLAN §2).
pub const BUS_NAME: &str = "io.github.smlblr.Linuxxy";

/// The `App1` interface name. `#[interface]` needs a literal, so `tests/app1.rs` asserts the
/// served interface carries this constant; every caller uses it instead of its own copy.
pub const INTERFACE: &str = "io.github.smlblr.Linuxxy.App1";

/// The object path `App1` is served at (PROJECT-PLAN §2.4).
pub const OBJECT_PATH: &str = "/io/github/smlblr/Linuxxy";

/// The `App1` interface, exposing `Version` and `TogglePopup` (TASK-2.3.3; API-CONTRACT.md).
pub struct App1 {
    pub on_toggle: Box<dyn Fn() + Send + Sync>,
}

#[interface(name = "io.github.smlblr.Linuxxy.App1")]
impl App1 {
    #[zbus(property)]
    fn version(&self) -> &str {
        env!("CARGO_PKG_VERSION")
    }

    #[zbus(name = "TogglePopup")]
    fn toggle_popup(&self) {
        (self.on_toggle)();
    }
}

/// Serves `App1` on an existing connection: registers the object at [`OBJECT_PATH`] **before**
/// requesting [`BUS_NAME`] with `DoNotQueue`, so a second instance fails rather than queueing
/// behind the first (zbus surfaces a taken name as `Error::NameTaken`).
pub async fn serve(
    connection: &zbus::Connection,
    on_toggle: impl Fn() + Send + Sync + 'static,
) -> zbus::Result<()> {
    connection
        .object_server()
        .at(
            OBJECT_PATH,
            App1 {
                on_toggle: Box::new(on_toggle),
            },
        )
        .await?;
    connection
        .request_name_with_flags(BUS_NAME, RequestNameFlags::DoNotQueue.into())
        .await?;
    Ok(())
}
