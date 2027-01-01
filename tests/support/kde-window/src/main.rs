//! A plain window for the KDE checks (TASK-5.2.1): KWin reports its app id as `desktopFileName`.
//!   kde-window APP_ID [WIDTH HEIGHT]
//! It prints `text=…` when its entry changes and `focus=true|false` when it gains or loses activation.

use gtk4::prelude::*;
use gtk4::{gio, glib};

fn main() -> glib::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(app_id) = args.first().cloned() else {
        eprintln!("usage: kde-window APP_ID [WIDTH HEIGHT]");
        return glib::ExitCode::from(2);
    };
    let size = |index: usize, default: i32| args.get(index).and_then(|v| v.parse().ok()).unwrap_or(default);
    let (width, height) = (size(1, 500), size(2, 300));
    let app = gtk4::Application::new(Some(&app_id), gio::ApplicationFlags::NON_UNIQUE);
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
