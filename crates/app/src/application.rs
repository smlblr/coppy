use std::cell::RefCell;
use std::rc::Rc;

use gettextrs::gettext;
use gtk4 as gtk;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use tracing::{info, warn};

use linuxxy_core::app1::BUS_NAME;
use linuxxy_desktop::{BridgeState, gnome};

/// Fixed window title matched by the GNOME Shell bridge extension; never translated (PROJECT-PLAN §5.9).
pub const POPUP_TITLE: &str = "linuxxy-popup";

pub struct LinuxxyApp {
    app: adw::Application,
    bridge_state: Rc<RefCell<BridgeState>>,
    _bus: zbus::Connection,
}

impl LinuxxyApp {
    pub fn new(bus: zbus::Connection) -> Self {
        // NON_UNIQUE so GApplication does not claim io.github.smlblr.Linuxxy and collide with zbus (PHASE-0.2-PLAN §4).
        let app = adw::Application::builder()
            .application_id(BUS_NAME)
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();

        app.connect_activate(build_ui);

        Self {
            app,
            bridge_state: Rc::new(RefCell::new(BridgeState::Missing)),
            _bus: bus,
        }
    }

    /// Run the bridge health check (TASK-0.3.1) and keep [`Self::bridge_state`] current. The zbus
    /// futures are polled on the GLib main context, so the change handler runs on the GTK side and
    /// M3's banner can bind to the state; nothing touches GTK from a zbus thread.
    pub fn start_bridge_tracking(&self) {
        let connection = self._bus.clone();
        let state = self.bridge_state.clone();
        glib::MainContext::default().spawn_local(async move {
            let tracked = gnome::track(&connection, move |probe| {
                *state.borrow_mut() = probe.state.clone();
                // Never a content line: no clipboard data exists yet, and §16.5 keeps it that way.
                info!("bridge state: {probe}");
            })
            .await;
            // The state stops updating from here on; say so instead of freezing silently.
            if let Err(err) = tracked {
                warn!("bridge state tracking stopped: {err}");
            }
        });
    }

    pub fn run(&self) -> glib::ExitCode {
        self.app.run_with_args::<&str>(&[])
    }
}

fn build_ui(app: &adw::Application) {
    if let Some(window) = app.active_window() {
        window.present();
        return;
    }

    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title(POPUP_TITLE)
        .content(&content)
        .build();
    window.update_property(&[gtk::accessible::Property::Label(&gettext(
        "Clipboard history",
    ))]);
    window.present();
}
