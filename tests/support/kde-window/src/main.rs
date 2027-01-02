//! A plain window for the KDE checks (TASK-5.2.1): KWin reports its app id as `desktopFileName`.
//!   kde-window APP_ID [WIDTH HEIGHT]
//!   kde-window --panel HEIGHT      a panel along the top edge, which takes its height off the work area
//! It prints `text=…` when its entry changes and `focus=true|false` when it gains or loses activation; with
//! KDE_WINDOW_TIMES set, also `at=<epoch ms>` before each text and `key=<modifiers and name>` for each key. KDE_WINDOW_WHITE
//! paints it white (TASK-5.3.5).

use std::time::{SystemTime, UNIX_EPOCH};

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
        let times = std::env::var_os("KDE_WINDOW_TIMES").is_some();
        entry.connect_changed(move |entry| {
            if times {
                println!("at={}", SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |t| t.as_millis()));
            }
            println!("text={}", entry.text());
        });
        let window = gtk4::ApplicationWindow::builder()
            .application(app)
            .title("kde-window")
            .default_width(width)
            .default_height(height)
            .child(&entry)
            .build();
        if times {
            let keys = gtk4::EventControllerKey::new();
            keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
            keys.connect_key_pressed(|_, key, _, state| {
                println!("key={}", gtk4::accelerator_name(key, state));
                glib::Propagation::Proceed
            });
            window.add_controller(keys);
        }
        if std::env::var_os("KDE_WINDOW_WHITE").is_some() {
            let css = gtk4::CssProvider::new();
            css.load_from_data("window, entry { background: white; box-shadow: none; outline: none; }");
            let display = WidgetExt::display(&window);
            gtk4::style_context_add_provider_for_display(&display, &css, gtk4::STYLE_PROVIDER_PRIORITY_USER);
        }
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
        // KWin makes a dock of this scope alone, as of Plasma's own panel.
        window.set_namespace(Some("dock"));
        window.set_default_size(1, height);
        for edge in [Edge::Left, Edge::Right, Edge::Top] {
            window.set_anchor(edge, true);
        }
        window.set_exclusive_zone(height);
        window.present();
    });
    app.run_with_args(&["kde-window"])
}
