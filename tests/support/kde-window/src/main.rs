//! A plain window for the KDE checks (TASK-5.2.1): KWin reports its app id as `desktopFileName`.
//!   kde-window APP_ID [WIDTH HEIGHT]
//!   kde-window --panel HEIGHT      a panel along the top edge, which takes its height off the work area
//! It prints `text=…` when its entry changes and `focus=true|false` when it gains or loses activation.

use gtk4::prelude::*;
use gtk4::{gio, glib};
use gtk4_layer_shell::{Edge, LayerShell};

fn main() -> glib::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let [flag, height] = args.as_slice()
        && flag == "--panel"
    {
        return panel(height.parse().unwrap_or(40));
    }
    let Some(app_id) = args.first().cloned() else {
        eprintln!("usage: kde-window APP_ID [WIDTH HEIGHT]");
        return glib::ExitCode::from(2);
    };
    let size = |index: usize, default: i32| args.get(index).and_then(|v| v.parse().ok()).unwrap_or(default);
    let (width, height) = (size(1, 500), size(2, 300));
    // GTK ends a program whose application id is invalid; without one KWin gets the program's name.
    let valid = gio::Application::id_is_valid(&app_id).then_some(app_id.as_str());
    glib::set_prgname(Some(&app_id));
    let app = gtk4::Application::new(valid, gio::ApplicationFlags::NON_UNIQUE);
    app.connect_activate(move |app| {
        let entry = gtk4::Entry::new();
        entry.connect_changed(|entry| println!("text={}", entry.text()));
        let window = gtk4::ApplicationWindow::builder()
            .application(app)
            .title("kde-window")
            .default_width(width)
            .default_height(height)
            .child(&entry)
            .build();
        window.connect_is_active_notify(|window| println!("focus={}", window.is_active()));
        window.present();
    });
    app.run_with_args(&[app_id])
}

fn panel(height: i32) -> glib::ExitCode {
    let app = gtk4::Application::new(Some("org.example.Panel"), gio::ApplicationFlags::NON_UNIQUE);
    app.connect_activate(move |app| {
        let window = gtk4::ApplicationWindow::new(app);
        window.init_layer_shell();
        window.set_default_size(1, height);
        for edge in [Edge::Left, Edge::Right, Edge::Top] {
            window.set_anchor(edge, true);
        }
        window.set_exclusive_zone(height);
        window.present();
    });
    app.run_with_args(&["kde-window"])
}
