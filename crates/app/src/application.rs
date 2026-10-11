use gettextrs::gettext;
use gtk4 as gtk;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;

use linuxxy_core::app1::BUS_NAME;

/// Fixed window title matched by the GNOME Shell bridge extension; never translated (PROJECT-PLAN §5.9).
pub const POPUP_TITLE: &str = "linuxxy-popup";

pub struct LinuxxyApp {
    app: adw::Application,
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

        Self { app, _bus: bus }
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
