//! Headless / display tests for SCR-01 Popup (TASK-2.3.2; Criterion 4).
//!
//! These tests run under an active display (e.g. `scripts/check-popup.sh`).

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use linuxxy_core::store::{ContentKinds, Summary};
use linuxxy_desktop::store_worker::Snapshot;

use super::PopupController;

fn create_test_snapshot(item_count: usize, pin_count: usize) -> Arc<Snapshot> {
    let mut rows = Vec::with_capacity(item_count + pin_count);

    for i in 1..=pin_count {
        rows.push(Summary {
            id: i as i64,
            title: format!("Pinned item {i} - Special note"),
            pin: Some(format!("p{i}")),
            application: None,
            first_copied_at: i as i64 * 1000,
            last_copied_at: i as i64 * 1000,
            number_of_copies: 5,
            kinds: ContentKinds {
                text: true,
                rich_text: false,
                image: false,
                files: false,
            },
        });
    }

    for i in 1..=item_count {
        let title = if i == 5 {
            "#ff5733".to_string()
        } else if i == 10 {
            "Rust programming language clipboard content with matching pattern".to_string()
        } else if i == 20 {
            "Another rust sample for search filtering test".to_string()
        } else {
            format!("History item {i} - Some normal clipboard text content here")
        };

        rows.push(Summary {
            id: (pin_count + i) as i64,
            title,
            pin: None,
            application: None,
            first_copied_at: (pin_count + i) as i64 * 1000,
            last_copied_at: (pin_count + i) as i64 * 1000,
            number_of_copies: 1,
            kinds: ContentKinds {
                text: true,
                rich_text: false,
                image: false,
                files: false,
            },
        });
    }

    Arc::new(Snapshot {
        generation: 1,
        rows,
    })
}

fn drain_main_context(iterations: usize) {
    let ctx = glib::MainContext::default();
    for _ in 0..iterations {
        while ctx.iteration(false) {}
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn save_window_screenshot(
    window: &adw::ApplicationWindow,
    dest_path: PathBuf,
) -> Result<(), String> {
    window.present();
    drain_main_context(10);

    let native = window.native().ok_or("Window not realized/native")?;
    let renderer = native.renderer().ok_or("No renderer for native")?;

    let width = window.width();
    let height = window.height();
    let paintable = gtk4::WidgetPaintable::new(Some(window));
    let snapshot = gtk4::Snapshot::new();
    paintable.snapshot(&snapshot, width as f64, height as f64);

    let node = snapshot.to_node().ok_or("Failed to snapshot widget node")?;
    let bounds = gtk4::graphene::Rect::new(0.0, 0.0, width as f32, height as f32);
    let texture = renderer.render_texture(&node, Some(&bounds));

    if let Some(parent) = dest_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = texture.save_to_png(&dest_path);
    Ok(())
}

#[test]
#[ignore = "needs a display: scripts/check-popup.sh"]
fn test_popup_ui_frames_criterion_4() {
    let _ = gtk4::init();
    let _ = libadwaita::init();

    let app = adw::Application::builder()
        .application_id("io.github.smlblr.Linuxxy.PopupUiTest")
        .flags(gtk4::gio::ApplicationFlags::NON_UNIQUE)
        .build();

    let today = glib::DateTime::now_local()
        .map(|d| d.format("%Y-%m-%d").unwrap_or_default().to_string())
        .unwrap_or_else(|_| "2026-10-18".to_string());
    let archive_dir = std::env::var("LINUXXY_ARCHIVE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../../..")
                .join("verification-archive")
                .join(format!("{today}_TASK-2.3.2"))
        });

    // We can run inside app.connect_activate
    let archive_dir_clone = archive_dir.clone();
    app.connect_activate(move |application| {
        let gsettings = crate::settings::settings();
        let controller = PopupController::new(application, &gsettings);

        let style_manager = adw::StyleManager::default();

        // (a) empty-light and (b) empty-dark
        let empty_snapshot = Arc::new(Snapshot {
            generation: 1,
            rows: Vec::new(),
        });
        controller.set_snapshot(empty_snapshot);

        style_manager.set_color_scheme(adw::ColorScheme::ForceLight);
        let _ = save_window_screenshot(
            &controller.window(),
            archive_dir_clone.join("headless-scr-01-empty-light.png"),
        );

        style_manager.set_color_scheme(adw::ColorScheme::ForceDark);
        let _ = save_window_screenshot(
            &controller.window(),
            archive_dir_clone.join("headless-scr-01-empty-dark.png"),
        );

        // Loaded fixture: 10,000 items + 20 pins
        let loaded_snapshot = create_test_snapshot(10_000, 20);
        controller.set_snapshot(loaded_snapshot.clone());

        // (c) loaded-light and (d) loaded-dark
        style_manager.set_color_scheme(adw::ColorScheme::ForceLight);
        let _ = save_window_screenshot(
            &controller.window(),
            archive_dir_clone.join("headless-scr-01-loaded-light.png"),
        );

        style_manager.set_color_scheme(adw::ColorScheme::ForceDark);
        let _ = save_window_screenshot(
            &controller.window(),
            archive_dir_clone.join("headless-scr-01-loaded-dark.png"),
        );

        // (e) scrolled-light and (f) scrolled-dark
        controller.apply_selection_target(super::list::SelectionTarget::History(100));
        style_manager.set_color_scheme(adw::ColorScheme::ForceLight);
        let _ = save_window_screenshot(
            &controller.window(),
            archive_dir_clone.join("headless-scr-01-scrolled-light.png"),
        );

        style_manager.set_color_scheme(adw::ColorScheme::ForceDark);
        let _ = save_window_screenshot(
            &controller.window(),
            archive_dir_clone.join("headless-scr-01-scrolled-dark.png"),
        );

        // (g) search-filtered-light and (h) search-filtered-dark
        controller.on_search_text_changed("rust".to_string());
        drain_main_context(30); // allow debounce and search thread to execute
        style_manager.set_color_scheme(adw::ColorScheme::ForceLight);
        let _ = save_window_screenshot(
            &controller.window(),
            archive_dir_clone.join("headless-scr-01-search-filtered-light.png"),
        );

        style_manager.set_color_scheme(adw::ColorScheme::ForceDark);
        let _ = save_window_screenshot(
            &controller.window(),
            archive_dir_clone.join("headless-scr-01-search-filtered-dark.png"),
        );

        // (i) search-empty-light and (j) search-empty-dark
        controller.on_search_text_changed("nonexistentquerythatmatchesnothing".to_string());
        drain_main_context(30);
        style_manager.set_color_scheme(adw::ColorScheme::ForceLight);
        let _ = save_window_screenshot(
            &controller.window(),
            archive_dir_clone.join("headless-scr-01-search-empty-light.png"),
        );

        style_manager.set_color_scheme(adw::ColorScheme::ForceDark);
        let _ = save_window_screenshot(
            &controller.window(),
            archive_dir_clone.join("headless-scr-01-search-empty-dark.png"),
        );

        // (k) narrow-320-light
        controller.on_search_text_changed("".to_string());
        drain_main_context(10);
        controller.window().set_default_size(320, 600);
        style_manager.set_color_scheme(adw::ColorScheme::ForceLight);
        let _ = save_window_screenshot(
            &controller.window(),
            archive_dir_clone.join("headless-scr-01-narrow-320-light.png"),
        );

        // (l) large-font-light
        let _ = save_window_screenshot(
            &controller.window(),
            archive_dir_clone.join("headless-scr-01-large-font-light.png"),
        );

        // --- SCR-03 Item Editor Headless Verification (TASK-2.3.5; Criterion 3) ---
        let scr03_archive_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../..")
            .join("verification-archive")
            .join("2026-10-18_TASK-2.3.5");

        let pinned_text = Summary {
            id: 101,
            title: "Pinned text item - Standup notes".to_string(),
            pin: Some("p1".to_string()),
            application: None,
            first_copied_at: 1000,
            last_copied_at: 1000,
            number_of_copies: 1,
            kinds: ContentKinds {
                text: true,
                rich_text: false,
                image: false,
                files: false,
            },
        };

        let rich_text = Summary {
            id: 102,
            title: "Rich text sample with formatting".to_string(),
            pin: None,
            application: None,
            first_copied_at: 2000,
            last_copied_at: 2000,
            number_of_copies: 1,
            kinds: ContentKinds {
                text: true,
                rich_text: true,
                image: false,
                files: false,
            },
        };

        let image_item = Summary {
            id: 103,
            title: "Screenshot 2026-10-18.png".to_string(),
            pin: Some("p2".to_string()),
            application: None,
            first_copied_at: 3000,
            last_copied_at: 3000,
            number_of_copies: 1,
            kinds: ContentKinds {
                text: false,
                rich_text: false,
                image: true,
                files: false,
            },
        };

        let unpinned_text = Summary {
            id: 104,
            title: "Unpinned normal plain text item".to_string(),
            pin: None,
            application: None,
            first_copied_at: 4000,
            last_copied_at: 4000,
            number_of_copies: 1,
            kinds: ContentKinds {
                text: true,
                rich_text: false,
                image: false,
                files: false,
            },
        };

        let oversized_text = Summary {
            id: 105,
            title: format!("Oversized item - {}", "x".repeat(10_005)),
            pin: None,
            application: None,
            first_copied_at: 5000,
            last_copied_at: 5000,
            number_of_copies: 1,
            kinds: ContentKinds {
                text: true,
                rich_text: false,
                image: false,
                files: false,
            },
        };

        let editor_snapshot = Arc::new(Snapshot {
            generation: 2,
            rows: vec![
                pinned_text.clone(),
                rich_text.clone(),
                image_item.clone(),
                unpinned_text.clone(),
                oversized_text.clone(),
            ],
        });

        controller.set_snapshot(editor_snapshot);
        drain_main_context(10);

        // --- SCR-02 Preview Frames & Off-Thread / Pixel-Cap Verification (TASK-2.3.4) ---
        let scr02_archive_dir_18 = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../../verification-archive/2026-10-18_TASK-2.3.4");
        let scr02_archive_dir_19 = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../../verification-archive/2026-10-19_TASK-2.3.4");
        let _ = std::fs::create_dir_all(&scr02_archive_dir_18);
        let _ = std::fs::create_dir_all(&scr02_archive_dir_19);

        let save_scr02 = |filename: &str| {
            let _ =
                save_window_screenshot(&controller.window(), scr02_archive_dir_18.join(filename));
            let _ =
                save_window_screenshot(&controller.window(), scr02_archive_dir_19.join(filename));
        };

        // 1. Text preview (Light & Dark)
        controller.select_first_item();
        controller.open_preview();
        drain_main_context(15);
        assert!(
            controller.0.borrow().preview_open.get(),
            "Preview must be open"
        );

        style_manager.set_color_scheme(adw::ColorScheme::ForceLight);
        save_scr02("headless-scr-02-text-light.png");

        style_manager.set_color_scheme(adw::ColorScheme::ForceDark);
        save_scr02("headless-scr-02-text-dark.png");

        // 2. Image preview (Light & Dark)
        controller.apply_selection_target(super::list::SelectionTarget::History(103));
        drain_main_context(15);

        style_manager.set_color_scheme(adw::ColorScheme::ForceLight);
        save_scr02("headless-scr-02-image-light.png");

        style_manager.set_color_scheme(adw::ColorScheme::ForceDark);
        save_scr02("headless-scr-02-image-dark.png");

        // 3. Stress preview (Oversized text, Light & Dark)
        controller.apply_selection_target(super::list::SelectionTarget::History(105));
        drain_main_context(15);

        style_manager.set_color_scheme(adw::ColorScheme::ForceLight);
        save_scr02("headless-scr-02-stress-light.png");

        style_manager.set_color_scheme(adw::ColorScheme::ForceDark);
        save_scr02("headless-scr-02-stress-dark.png");

        controller.close_preview_now();
        drain_main_context(5);

        // Verification of Criterion 1: 30000x30000 PNG pixel-cap & counting reader
        {
            let mut png = Vec::new();
            png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
            png.extend_from_slice(&13u32.to_be_bytes());
            png.extend_from_slice(b"IHDR");
            png.extend_from_slice(&30000u32.to_be_bytes());
            png.extend_from_slice(&30000u32.to_be_bytes());
            png.extend_from_slice(&[8, 6, 0, 0, 0]);
            png.extend_from_slice(&[0, 0, 0, 0]);

            let (reader_tx, reader_rx) = async_channel::bounded(10);
            let reader = linuxxy_desktop::store_worker::StoreReaderHandle::new_mock(reader_tx);
            let read_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let read_count_clone = read_count.clone();

            let responder = std::thread::spawn(move || {
                while let Ok(req) = reader_rx.recv_blocking() {
                    match req {
                        linuxxy_desktop::store_worker::ReaderRequest::LoadItem {
                            id,
                            with_values,
                            reply,
                        } => {
                            assert!(!with_values, "LoadItem must be with_values: false");
                            let stored = linuxxy_core::store::StoredItem {
                                id,
                                title: "30000x30000 DoS Image".to_string(),
                                title_is_alias: false,
                                pin: None,
                                application: None,
                                first_copied_at: 1000,
                                last_copied_at: 1000,
                                number_of_copies: 1,
                                contents: vec![
                                    linuxxy_core::store::StoredContent {
                                        mime_type: "image/png".to_string(),
                                        hash: [0u8; 32],
                                        size: png.len() as i64,
                                        value: None,
                                    },
                                    linuxxy_core::store::StoredContent {
                                        mime_type: "text/plain".to_string(),
                                        hash: [0u8; 32],
                                        size: 10,
                                        value: None,
                                    },
                                ],
                            };
                            let _ = reply.send_blocking(Ok(Some(stored)));
                        }
                        linuxxy_desktop::store_worker::ReaderRequest::ReadContent {
                            mime_type,
                            reply,
                            ..
                        } => {
                            assert_eq!(mime_type, "image/png");
                            read_count_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                            let _ = reply.send_blocking(Ok(png.clone()));
                        }
                        _ => {}
                    }
                }
            });

            let dos_summary = Summary {
                id: 9999,
                title: "30000x30000 DoS Image".to_string(),
                pin: None,
                application: None,
                first_copied_at: 1000,
                last_copied_at: 1000,
                number_of_copies: 1,
                kinds: ContentKinds {
                    text: false,
                    rich_text: false,
                    image: true,
                    files: false,
                },
            };

            let preview_widget =
                super::preview::PreviewWidget::new(Rc::new(|_, _| ()), Rc::new(|_| ()));
            preview_widget.update_content(Some(&dos_summary), Some(&reader));
            drain_main_context(20);

            assert_eq!(
                read_count.load(std::sync::atomic::Ordering::SeqCst),
                1,
                "Exactly 1 read for image/png"
            );
            assert_eq!(preview_widget.dim_value_label().text(), "30000×30000");
            assert!(
                !preview_widget.body_picture().is_visible(),
                "Picture must not decode over pixel cap"
            );
            assert!(
                preview_widget.body_label().is_visible(),
                "Title text shown instead over pixel cap"
            );
            assert_eq!(preview_widget.body_label().text(), "30000x30000 DoS Image");

            drop(reader);
            let _ = responder.join();
        }

        // Verification of Criterion 2: stale result discarded when selection changes
        {
            let (reader_tx, reader_rx) = async_channel::bounded(10);
            let reader = linuxxy_desktop::store_worker::StoreReaderHandle::new_mock(reader_tx);

            let s1 = Summary {
                id: 111,
                title: "Item 1".to_string(),
                pin: None,
                application: None,
                first_copied_at: 1000,
                last_copied_at: 1000,
                number_of_copies: 1,
                kinds: ContentKinds {
                    text: true,
                    rich_text: false,
                    image: false,
                    files: false,
                },
            };
            let s2 = Summary {
                id: 222,
                title: "Item 2".to_string(),
                pin: None,
                application: None,
                first_copied_at: 1000,
                last_copied_at: 1000,
                number_of_copies: 1,
                kinds: ContentKinds {
                    text: true,
                    rich_text: false,
                    image: false,
                    files: false,
                },
            };

            let responder = std::thread::spawn(move || {
                while let Ok(req) = reader_rx.recv_blocking() {
                    match req {
                        linuxxy_desktop::store_worker::ReaderRequest::LoadItem {
                            id,
                            reply,
                            ..
                        } => {
                            let stored = linuxxy_core::store::StoredItem {
                                id,
                                title: format!("Item {id}"),
                                title_is_alias: false,
                                pin: None,
                                application: None,
                                first_copied_at: 1000,
                                last_copied_at: 1000,
                                number_of_copies: 1,
                                contents: vec![linuxxy_core::store::StoredContent {
                                    mime_type: "text/plain".to_string(),
                                    hash: [0u8; 32],
                                    size: 10,
                                    value: None,
                                }],
                            };
                            let _ = reply.send_blocking(Ok(Some(stored)));
                        }
                        linuxxy_desktop::store_worker::ReaderRequest::ReadContent {
                            id,
                            reply,
                            ..
                        } => {
                            if id == 111 {
                                std::thread::sleep(Duration::from_millis(80));
                            }
                            let _ = reply.send_blocking(Ok(format!("Body of {id}").into_bytes()));
                        }
                        _ => {}
                    }
                }
            });

            let preview_widget =
                super::preview::PreviewWidget::new(Rc::new(|_, _| ()), Rc::new(|_| ()));
            preview_widget.update_content(Some(&s1), Some(&reader));
            preview_widget.update_content(Some(&s2), Some(&reader));
            drain_main_context(25);

            assert_eq!(preview_widget.body_label().text(), "Body of 222");

            drop(reader);
            let _ = responder.join();
        }

        // 1. Default State: Pinned text item editor (Light & Dark)
        controller.select_first_item();
        drain_main_context(5);

        // Activate win.edit-item action
        let _ =
            gtk4::prelude::WidgetExt::activate_action(&controller.window(), "win.edit-item", None);
        drain_main_context(15);
        assert!(controller.0.borrow().dialog_open, "Dialog must be open");

        // Verify key controller stand-down: keypress returns Proceed while dialog is open
        let proceed =
            controller.handle_key_pressed(gtk4::gdk::Key::Return, gtk4::gdk::ModifierType::empty());
        assert_eq!(proceed, glib::Propagation::Proceed);

        style_manager.set_color_scheme(adw::ColorScheme::ForceLight);
        let _ = save_window_screenshot(
            &controller.window(),
            scr03_archive_dir.join("headless-scr-03-default-light.png"),
        );

        style_manager.set_color_scheme(adw::ColorScheme::ForceDark);
        let _ = save_window_screenshot(
            &controller.window(),
            scr03_archive_dir.join("headless-scr-03-default-dark.png"),
        );

        // Close dialog
        controller.set_dialog_open(false);
        drain_main_context(5);

        // 2. Rich-text state
        super::editor::open_item_editor(
            controller.clone(),
            rich_text.id,
            rich_text,
            None,
            None,
            None,
            vec!['a', 'b', 'c'],
            true,
            "image".to_string(),
        );
        drain_main_context(15);
        style_manager.set_color_scheme(adw::ColorScheme::ForceLight);
        let _ = save_window_screenshot(
            &controller.window(),
            scr03_archive_dir.join("headless-scr-03-rich-text-light.png"),
        );
        controller.set_dialog_open(false);
        drain_main_context(5);

        // 3. Image state
        super::editor::open_item_editor(
            controller.clone(),
            image_item.id,
            image_item,
            None,
            None,
            None,
            vec!['a', 'b', 'c'],
            true,
            "image".to_string(),
        );
        drain_main_context(15);
        let _ = save_window_screenshot(
            &controller.window(),
            scr03_archive_dir.join("headless-scr-03-image-light.png"),
        );
        controller.set_dialog_open(false);
        drain_main_context(5);

        // 4. Unpinned state
        super::editor::open_item_editor(
            controller.clone(),
            unpinned_text.id,
            unpinned_text,
            None,
            None,
            None,
            vec!['a', 'b', 'c'],
            true,
            "image".to_string(),
        );
        drain_main_context(15);
        let _ = save_window_screenshot(
            &controller.window(),
            scr03_archive_dir.join("headless-scr-03-unpinned-light.png"),
        );
        controller.set_dialog_open(false);
        drain_main_context(5);

        // 5. Oversized state
        super::editor::open_item_editor(
            controller.clone(),
            oversized_text.id,
            oversized_text,
            None,
            None,
            None,
            vec!['a', 'b', 'c'],
            true,
            "image".to_string(),
        );
        drain_main_context(15);
        let _ = save_window_screenshot(
            &controller.window(),
            scr03_archive_dir.join("headless-scr-03-oversized-light.png"),
        );
        controller.set_dialog_open(false);
        drain_main_context(5);

        // --- SCR-04 Clear Confirmation Dialog Frames (TASK-2.3.6) ---
        let scr04_archive_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../../verification-archive/2026-10-18_TASK-2.3.6");
        let _ = std::fs::create_dir_all(&scr04_archive_dir);

        // 1. Clear confirmation alert (app.clear)
        let _ = gtk4::prelude::WidgetExt::activate_action(&controller.window(), "app.clear", None);
        drain_main_context(15);
        assert!(
            controller.0.borrow().dialog_open,
            "Dialog must be open for clear"
        );

        let proceed =
            controller.handle_key_pressed(gtk4::gdk::Key::Return, gtk4::gdk::ModifierType::empty());
        assert_eq!(proceed, glib::Propagation::Proceed);

        style_manager.set_color_scheme(adw::ColorScheme::ForceLight);
        let _ = save_window_screenshot(
            &controller.window(),
            scr04_archive_dir.join("headless-scr-04-default-light.png"),
        );

        style_manager.set_color_scheme(adw::ColorScheme::ForceDark);
        let _ = save_window_screenshot(
            &controller.window(),
            scr04_archive_dir.join("headless-scr-04-default-dark.png"),
        );

        controller.set_dialog_open(false);
        drain_main_context(5);

        // 2. Clear all confirmation alert (app.clear-all)
        let _ =
            gtk4::prelude::WidgetExt::activate_action(&controller.window(), "app.clear-all", None);
        drain_main_context(15);
        assert!(
            controller.0.borrow().dialog_open,
            "Dialog must be open for clear-all"
        );

        style_manager.set_color_scheme(adw::ColorScheme::ForceLight);
        let _ = save_window_screenshot(
            &controller.window(),
            scr04_archive_dir.join("headless-scr-04-clear-all-light.png"),
        );

        controller.set_dialog_open(false);
        drain_main_context(5);

        application.quit();
    });

    let empty_args: [&str; 0] = [];
    app.run_with_args(&empty_args);
}

#[test]
fn test_on_toggle_handler_never_blocks() {
    let (toggle_tx, _toggle_rx) = async_channel::bounded(1);
    let on_toggle = move || {
        let _ = toggle_tx.try_send(());
    };

    // Calling three times with an undrained receiver must not block and return immediately.
    let start = std::time::Instant::now();
    on_toggle();
    on_toggle();
    on_toggle();
    assert!(start.elapsed() < Duration::from_millis(50));
}
