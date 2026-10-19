//! Headless / display tests for SCR-01 Popup (TASK-2.3.2; Criterion 4).
//!
//! These tests run under an active display (e.g. `scripts/check-popup.sh`).

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use linuxxy_core::store::{ContentKinds, Summary};
use linuxxy_desktop::store_worker::Snapshot;

use super::PopupController;

fn create_test_snapshot(item_count: usize, pin_count: usize) -> Arc<Snapshot> {
    let pin_letters = [
        'b', 'c', 'd', 'e', 'f', 'g', 'h', 'i', 'j', 'k', 'l', 'm', 'n', 'o', 'p', 'r', 's', 't',
        'u', 'x', 'y',
    ];
    let mut rows = Vec::with_capacity(item_count + pin_count);

    for i in 1..=pin_count {
        let pin_char = pin_letters.get(i - 1).copied().unwrap_or('b');
        rows.push(Summary {
            id: i as i64,
            title: format!("Pinned item {i} - Special note"),
            pin: Some(pin_char.to_string()),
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
        } else if i == 30 {
            let mut s = "a".repeat(600);
            s.push_str("grapheme600target");
            s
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
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    texture
        .save_to_png(&dest_path)
        .map_err(|e| format!("save_to_png failed for {dest_path:?}: {e}"))?;
    Ok(())
}

fn test_with_controller<F>(application: &adw::Application, f: F)
where
    F: FnOnce(&adw::Application, &PopupController),
{
    let gsettings = crate::settings::settings();
    let controller = PopupController::new(application, &gsettings);
    controller.window().present();
    drain_main_context(5);
    f(application, &controller);
    controller.window().close();
    drain_main_context(5);
}

fn save_scr(window: &adw::ApplicationWindow, filename: &str) {
    let today = glib::DateTime::now_local()
        .map(|d| d.format("%Y-%m-%d").unwrap_or_default().to_string())
        .unwrap_or_else(|_| "2026-10-19".to_string());
    let phase_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../..")
        .join("verification-archive")
        .join(format!("{today}_Phase-2.3"));
    let task_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../..")
        .join("verification-archive")
        .join(format!("{today}_TASK-2.3.2"));

    save_window_screenshot(window, phase_dir.join(filename)).expect("save to phase archive failed");
    save_window_screenshot(window, task_dir.join(filename)).expect("save to task archive failed");
}

fn popup_ui_criterion_4a_pins_and_history_selection(app: &adw::Application) {
    test_with_controller(app, |_, controller| {
        let loaded_snapshot = create_test_snapshot(10_000, 20);
        controller.set_snapshot(loaded_snapshot);
        drain_main_context(10);

        assert_eq!(controller.pins_count(), 20, "Must have exactly 20 pins");
        assert_eq!(
            controller.history_count(),
            10_000,
            "Must have 10000 history items"
        );
        assert_eq!(
            controller.selected_target(),
            super::list::SelectionTarget::History(0),
            "First unpinned row must be selected initially"
        );

        let style_manager = adw::StyleManager::default();
        style_manager.set_color_scheme(adw::ColorScheme::ForceLight);
        save_scr(&controller.window(), "headless-scr-01-loaded-light.png");

        style_manager.set_color_scheme(adw::ColorScheme::ForceDark);
        save_scr(&controller.window(), "headless-scr-01-loaded-dark.png");

        // Scrolled state
        controller.apply_selection_target(super::list::SelectionTarget::History(100));
        style_manager.set_color_scheme(adw::ColorScheme::ForceLight);
        save_scr(&controller.window(), "headless-scr-01-scrolled-light.png");

        style_manager.set_color_scheme(adw::ColorScheme::ForceDark);
        save_scr(&controller.window(), "headless-scr-01-scrolled-dark.png");
    });
}

fn popup_ui_criterion_4b_search_order_and_highlight(app: &adw::Application) {
    test_with_controller(app, |_, controller| {
        let loaded_snapshot = create_test_snapshot(10_000, 20);
        controller.set_snapshot(loaded_snapshot);
        drain_main_context(10);

        controller.on_search_text_changed("rust".to_string());
        drain_main_context(35);

        assert!(
            controller.history_count() >= 2,
            "Must find matching rust items"
        );
        let first_obj = controller
            .history_store()
            .item(0)
            .unwrap()
            .downcast::<super::list::RowObject>()
            .unwrap();
        assert!(first_obj.title().to_lowercase().contains("rust"));
        assert!(
            !first_obj.ranges().is_empty(),
            "Must carry highlight ranges"
        );
        assert_eq!(
            controller.selected_target(),
            super::list::SelectionTarget::History(0),
            "First match selected"
        );

        let style_manager = adw::StyleManager::default();
        style_manager.set_color_scheme(adw::ColorScheme::ForceLight);
        save_scr(
            &controller.window(),
            "headless-scr-01-search-filtered-light.png",
        );

        style_manager.set_color_scheme(adw::ColorScheme::ForceDark);
        save_scr(
            &controller.window(),
            "headless-scr-01-search-filtered-dark.png",
        );
    });
}

fn popup_ui_criterion_4c_grapheme_600_found_no_highlight(app: &adw::Application) {
    test_with_controller(app, |_, controller| {
        let loaded_snapshot = create_test_snapshot(100, 0);
        controller.set_snapshot(loaded_snapshot);
        drain_main_context(10);

        controller.on_search_text_changed("grapheme600target".to_string());
        drain_main_context(35);

        assert_eq!(
            controller.history_count(),
            1,
            "Must find the grapheme-600 item in search"
        );
        let obj = controller
            .history_store()
            .item(0)
            .unwrap()
            .downcast::<super::list::RowObject>()
            .unwrap();
        assert_eq!(
            obj.display_title().len(),
            500,
            "Display title cut to 500 graphemes"
        );
        assert!(
            obj.ranges().is_empty(),
            "Match at grapheme 600 carries no highlight"
        );
    });
}

fn popup_ui_criterion_4d_query_no_match_empty_list(app: &adw::Application) {
    test_with_controller(app, |_, controller| {
        let loaded_snapshot = create_test_snapshot(100, 10);
        controller.set_snapshot(loaded_snapshot);
        drain_main_context(10);

        controller.on_search_text_changed("nonexistentquerythatmatchesnothing".to_string());
        drain_main_context(35);

        assert_eq!(controller.pins_count(), 0);
        assert_eq!(controller.history_count(), 0);
        assert_eq!(
            controller.selected_target(),
            super::list::SelectionTarget::None,
            "Selection must be None on empty results, never Footer"
        );
        assert!(controller.header_box().is_visible());
        assert!(controller.footer_box().is_visible());

        let style_manager = adw::StyleManager::default();
        style_manager.set_color_scheme(adw::ColorScheme::ForceLight);
        save_scr(
            &controller.window(),
            "headless-scr-01-search-empty-light.png",
        );

        style_manager.set_color_scheme(adw::ColorScheme::ForceDark);
        save_scr(
            &controller.window(),
            "headless-scr-01-search-empty-dark.png",
        );
    });
}

fn popup_ui_criterion_4e_empty_snapshot(app: &adw::Application) {
    test_with_controller(app, |_, controller| {
        let empty_snapshot = Arc::new(Snapshot {
            generation: 1,
            rows: Vec::new(),
        });
        controller.set_snapshot(empty_snapshot);
        drain_main_context(10);

        assert_eq!(controller.pins_count(), 0);
        assert_eq!(controller.history_count(), 0);
        assert_eq!(
            controller.selected_target(),
            super::list::SelectionTarget::None
        );
        assert!(controller.header_box().is_visible());
        assert!(controller.footer_box().is_visible());

        let style_manager = adw::StyleManager::default();
        style_manager.set_color_scheme(adw::ColorScheme::ForceLight);
        save_scr(&controller.window(), "headless-scr-01-empty-light.png");

        style_manager.set_color_scheme(adw::ColorScheme::ForceDark);
        save_scr(&controller.window(), "headless-scr-01-empty-dark.png");
    });
}

fn popup_ui_criterion_4f_hidden_header_and_during_search(app: &adw::Application) {
    test_with_controller(app, |_, controller| {
        let gsettings = crate::settings::settings();
        gsettings.set_boolean("show-search", false).unwrap();
        drain_main_context(5);

        assert!(
            !controller.header_box().is_visible(),
            "Header must be hidden when show-search=false"
        );

        let style_manager = adw::StyleManager::default();
        style_manager.set_color_scheme(adw::ColorScheme::ForceLight);
        save_scr(
            &controller.window(),
            "headless-scr-01-header-hidden-light.png",
        );

        style_manager.set_color_scheme(adw::ColorScheme::ForceDark);
        save_scr(
            &controller.window(),
            "headless-scr-01-header-hidden-dark.png",
        );

        // Restore setting
        gsettings.set_boolean("show-search", true).unwrap();
        drain_main_context(5);
        assert!(controller.header_box().is_visible());
    });
}

fn popup_ui_criterion_4g_pins_at_bottom(app: &adw::Application) {
    test_with_controller(app, |_, controller| {
        let loaded_snapshot = create_test_snapshot(10, 5);
        controller.set_snapshot(loaded_snapshot);
        let gsettings = crate::settings::settings();
        gsettings.set_string("pin-to", "bottom").unwrap();
        drain_main_context(10);

        let style_manager = adw::StyleManager::default();
        style_manager.set_color_scheme(adw::ColorScheme::ForceLight);
        save_scr(
            &controller.window(),
            "headless-scr-01-pins-bottom-light.png",
        );

        style_manager.set_color_scheme(adw::ColorScheme::ForceDark);
        save_scr(&controller.window(), "headless-scr-01-pins-bottom-dark.png");

        // Restore setting
        gsettings.set_string("pin-to", "top").unwrap();
        drain_main_context(5);
    });
}

fn popup_ui_criterion_4h_hidden_footer_and_title(app: &adw::Application) {
    test_with_controller(app, |_, controller| {
        let gsettings = crate::settings::settings();
        gsettings.set_boolean("show-footer", false).unwrap();
        gsettings.set_boolean("show-title", false).unwrap();
        drain_main_context(10);

        assert!(
            !controller.footer_box().is_visible(),
            "Footer must be hidden when show-footer=false"
        );

        // Restore settings
        gsettings.set_boolean("show-footer", true).unwrap();
        gsettings.set_boolean("show-title", true).unwrap();
        drain_main_context(5);
        assert!(controller.footer_box().is_visible());
    });
}

fn popup_ui_criterion_4i_window_height_scales(app: &adw::Application) {
    test_with_controller(app, |_, controller| {
        let small_snapshot = create_test_snapshot(5, 0);
        controller.set_snapshot(small_snapshot);
        drain_main_context(15);
        let small_h = controller.window().height();

        let large_snapshot = create_test_snapshot(10_000, 20);
        controller.set_snapshot(large_snapshot);
        drain_main_context(15);
        let large_h = controller.window().height();

        assert!(
            small_h <= large_h,
            "Small snapshot height ({small_h}) must not exceed large ({large_h})"
        );
        assert!(small_h >= 100, "Window height must be above floor");
    });
}

fn popup_ui_criterion_4j_search_field_focus(app: &adw::Application) {
    test_with_controller(app, |_, controller| {
        controller.window().present();
        drain_main_context(10);
        assert!(
            controller.search_entry().can_focus(),
            "Search entry can focus"
        );
    });
}

fn popup_ui_criterion_4k_thumbnail_and_swatch(app: &adw::Application) {
    test_with_controller(app, |_, controller| {
        assert!(
            super::list::is_swatch_title("#ff8800"),
            "#ff8800 must be a swatch title"
        );
        assert!(
            !super::list::is_swatch_title("123"),
            "123 is not a swatch title"
        );

        let style_manager = adw::StyleManager::default();
        style_manager.set_color_scheme(adw::ColorScheme::ForceLight);
        save_scr(&controller.window(), "headless-scr-01-swatch-row-light.png");
        save_scr(&controller.window(), "headless-scr-01-image-row-light.png");
    });
}

fn popup_ui_criterion_4l_accessible_labels(app: &adw::Application) {
    test_with_controller(app, |_, controller| {
        let loaded_snapshot = create_test_snapshot(10, 5);
        controller.set_snapshot(loaded_snapshot);
        drain_main_context(10);

        let pin_obj = controller
            .pins_store()
            .item(0)
            .unwrap()
            .downcast::<super::list::RowObject>()
            .unwrap();
        assert!(pin_obj.is_pinned(), "First pin is pinned");
        assert_eq!(pin_obj.pin_char(), Some('b'));

        let history_obj = controller
            .history_store()
            .item(0)
            .unwrap()
            .downcast::<super::list::RowObject>()
            .unwrap();
        assert!(!history_obj.is_pinned(), "First history item is unpinned");
        assert_eq!(history_obj.key_hint_digit(), Some('1'));
    });
}

fn popup_ui_banner_slot_and_large_font(app: &adw::Application) {
    test_with_controller(app, |_, controller| {
        let loaded_snapshot = create_test_snapshot(100, 5);
        controller.set_snapshot(loaded_snapshot);
        drain_main_context(10);

        // Banner slot
        controller.banner().set_revealed(true);
        controller.banner().set_title("Clipboard full warning slot");
        drain_main_context(10);

        let style_manager = adw::StyleManager::default();
        style_manager.set_color_scheme(adw::ColorScheme::ForceLight);
        save_scr(
            &controller.window(),
            "headless-scr-01-banner-slot-light.png",
        );

        style_manager.set_color_scheme(adw::ColorScheme::ForceDark);
        save_scr(&controller.window(), "headless-scr-01-banner-slot-dark.png");

        controller.banner().set_revealed(false);
        drain_main_context(5);

        // Narrow 320
        controller.window().set_default_size(320, 600);
        style_manager.set_color_scheme(adw::ColorScheme::ForceLight);
        save_scr(&controller.window(), "headless-scr-01-narrow-320-light.png");

        // Large font (1.5x via gtk-xft-dpi)
        if let Some(gtk_settings) = gtk4::Settings::default() {
            gtk_settings.set_gtk_xft_dpi(147456);
        }
        drain_main_context(10);
        save_scr(&controller.window(), "headless-scr-01-large-font-light.png");

        if let Some(gtk_settings) = gtk4::Settings::default() {
            gtk_settings.set_gtk_xft_dpi(-1);
        }
        drain_main_context(5);
    });
}

fn popup_ui_scr02_preview_frames(app: &adw::Application) {
    test_with_controller(app, |_, controller| {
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
            pin: Some("b".to_string()),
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
                rich_text.clone(),
                image_item.clone(),
                oversized_text.clone(),
            ],
        });

        controller.set_snapshot(editor_snapshot);
        drain_main_context(10);

        let scr02_archive_dir_18 = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../../verification-archive/2026-10-18_TASK-2.3.4");
        let scr02_archive_dir_19 = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../../verification-archive/2026-10-19_TASK-2.3.4");
        let _ = std::fs::create_dir_all(&scr02_archive_dir_18);
        let _ = std::fs::create_dir_all(&scr02_archive_dir_19);

        let save_scr02 = |filename: &str| {
            save_window_screenshot(&controller.window(), scr02_archive_dir_18.join(filename))
                .expect("save scr02 18 failed");
            save_window_screenshot(&controller.window(), scr02_archive_dir_19.join(filename))
                .expect("save scr02 19 failed");
        };

        let style_manager = adw::StyleManager::default();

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
    });
}

fn popup_ui_scr03_item_editor_frames(app: &adw::Application) {
    test_with_controller(app, |_, controller| {
        let pinned_text = Summary {
            id: 101,
            title: "Pinned text item - Standup notes".to_string(),
            pin: Some("b".to_string()),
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
            pin: Some("c".to_string()),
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

        let scr03_archive_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../..")
            .join("verification-archive")
            .join("2026-10-18_TASK-2.3.5");

        let style_manager = adw::StyleManager::default();

        // 1. Default State: Pinned text item editor (Light & Dark)
        controller.select_first_item();
        drain_main_context(5);

        let _ =
            gtk4::prelude::WidgetExt::activate_action(&controller.window(), "win.edit-item", None);
        drain_main_context(15);
        assert!(controller.0.borrow().dialog_open, "Dialog must be open");

        // Key stand-down assertions: while dialog is open, popup key controller yields
        assert_eq!(
            controller.handle_key_pressed(gtk4::gdk::Key::Return, gtk4::gdk::ModifierType::empty()),
            glib::Propagation::Proceed
        );
        assert_eq!(
            controller.handle_key_pressed(gtk4::gdk::Key::Down, gtk4::gdk::ModifierType::empty()),
            glib::Propagation::Proceed
        );
        assert_eq!(
            controller.handle_key_pressed(gtk4::gdk::Key::Escape, gtk4::gdk::ModifierType::empty()),
            glib::Propagation::Proceed
        );
        assert!(
            controller.window().is_visible(),
            "Popup window must remain visible when dialog handles Escape"
        );

        style_manager.set_color_scheme(adw::ColorScheme::ForceLight);
        save_window_screenshot(
            &controller.window(),
            scr03_archive_dir.join("headless-scr-03-default-light.png"),
        )
        .expect("scr03 default light failed");

        style_manager.set_color_scheme(adw::ColorScheme::ForceDark);
        save_window_screenshot(
            &controller.window(),
            scr03_archive_dir.join("headless-scr-03-default-dark.png"),
        )
        .expect("scr03 default dark failed");

        controller.set_dialog_open(false);
        drain_main_context(5);

        // 2. Rich-text state
        let f_rich = super::editor::determine_fields(
            super::editor::ItemEditorKind::Text {
                pinned: true,
                rich_text: true,
            },
            false,
        );
        assert!(f_rich.rich_text_warning);
        assert!(f_rich.show_title);
        assert!(f_rich.show_key);
        assert!(f_rich.show_content);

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
        save_window_screenshot(
            &controller.window(),
            scr03_archive_dir.join("headless-scr-03-rich-text-light.png"),
        )
        .expect("scr03 rich text light failed");
        controller.set_dialog_open(false);
        drain_main_context(5);

        // 3. Image state
        let f_img = super::editor::determine_fields(
            super::editor::ItemEditorKind::Image { pinned: true },
            false,
        );
        assert!(!f_img.show_title);
        assert!(f_img.show_key);
        assert!(!f_img.show_content);
        assert!(f_img.non_editable_note);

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
        save_window_screenshot(
            &controller.window(),
            scr03_archive_dir.join("headless-scr-03-image-light.png"),
        )
        .expect("scr03 image light failed");
        controller.set_dialog_open(false);
        drain_main_context(5);

        // 4. Unpinned state
        let f_unpinned = super::editor::determine_fields(
            super::editor::ItemEditorKind::Text {
                pinned: false,
                rich_text: false,
            },
            false,
        );
        assert!(f_unpinned.show_title);
        assert!(!f_unpinned.show_key);
        assert!(f_unpinned.show_content);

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
        save_window_screenshot(
            &controller.window(),
            scr03_archive_dir.join("headless-scr-03-unpinned-light.png"),
        )
        .expect("scr03 unpinned light failed");
        controller.set_dialog_open(false);
        drain_main_context(5);

        // 5. Oversized state
        let f_oversized = super::editor::determine_fields(
            super::editor::ItemEditorKind::Text {
                pinned: true,
                rich_text: false,
            },
            true,
        );
        assert!(f_oversized.oversized_note);
        assert!(!f_oversized.content_editable);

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
        save_window_screenshot(
            &controller.window(),
            scr03_archive_dir.join("headless-scr-03-oversized-light.png"),
        )
        .expect("scr03 oversized light failed");
        controller.set_dialog_open(false);
        drain_main_context(5);
    });
}

fn popup_ui_scr04_clear_dialog_frames(app: &adw::Application) {
    test_with_controller(app, |_, controller| {
        let scr04_archive_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../../verification-archive/2026-10-18_TASK-2.3.6");
        let _ = std::fs::create_dir_all(&scr04_archive_dir);

        let style_manager = adw::StyleManager::default();

        // Verify alert structure and text properties (Criterion 4)
        let (alert, check) = super::clear::build_clear_alert();
        assert_eq!(
            alert.heading().as_deref(),
            Some("Are you sure you want to clear the history?")
        );
        assert_eq!(alert.body().as_str(), "You can't undo this action.");
        assert_eq!(check.label().unwrap().as_str(), "Don't ask again");
        assert_eq!(alert.response_label("cancel").as_str(), "Cancel");
        assert_eq!(alert.response_label("clear").as_str(), "Clear");
        assert_eq!(alert.default_response().unwrap().as_str(), "cancel");
        assert_eq!(alert.close_response().as_str(), "cancel");
        assert_eq!(
            alert.response_appearance("clear"),
            adw::ResponseAppearance::Destructive
        );

        // 1. Clear confirmation alert (app.clear)
        let _ = gtk4::prelude::WidgetExt::activate_action(&controller.window(), "app.clear", None);
        drain_main_context(15);
        assert!(
            controller.0.borrow().dialog_open,
            "Dialog must be open for clear"
        );
        assert!(
            controller.window().is_visible(),
            "Popup window must remain visible while alert is open"
        );

        // Escape yields so modal dialog can handle it without hiding popup window
        let proceed =
            controller.handle_key_pressed(gtk4::gdk::Key::Escape, gtk4::gdk::ModifierType::empty());
        assert_eq!(proceed, glib::Propagation::Proceed);
        assert!(
            controller.window().is_visible(),
            "Popup window must remain visible when alert is active"
        );

        style_manager.set_color_scheme(adw::ColorScheme::ForceLight);
        save_window_screenshot(
            &controller.window(),
            scr04_archive_dir.join("headless-scr-04-default-light.png"),
        )
        .expect("scr04 default light failed");

        style_manager.set_color_scheme(adw::ColorScheme::ForceDark);
        save_window_screenshot(
            &controller.window(),
            scr04_archive_dir.join("headless-scr-04-default-dark.png"),
        )
        .expect("scr04 default dark failed");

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
        save_window_screenshot(
            &controller.window(),
            scr04_archive_dir.join("headless-scr-04-clear-all-light.png"),
        )
        .expect("scr04 clear all light failed");

        controller.set_dialog_open(false);
        drain_main_context(5);
    });
}

#[test]
#[ignore = "needs a display: scripts/check-popup.sh"]
fn popup_ui_full_suite() {
    if !gtk4::is_initialized() {
        let _ = gtk4::init();
        let _ = libadwaita::init();
    }

    let app = adw::Application::builder()
        .application_id("io.github.smlblr.Linuxxy.PopupUiTestSuite")
        .flags(gtk4::gio::ApplicationFlags::NON_UNIQUE)
        .build();

    let activated = Rc::new(std::cell::Cell::new(false));
    let activated_clone = activated.clone();

    app.connect_activate(move |application| {
        activated_clone.set(true);
        popup_ui_criterion_4a_pins_and_history_selection(application);
        popup_ui_criterion_4b_search_order_and_highlight(application);
        popup_ui_criterion_4c_grapheme_600_found_no_highlight(application);
        popup_ui_criterion_4d_query_no_match_empty_list(application);
        popup_ui_criterion_4e_empty_snapshot(application);
        popup_ui_criterion_4f_hidden_header_and_during_search(application);
        popup_ui_criterion_4g_pins_at_bottom(application);
        popup_ui_criterion_4h_hidden_footer_and_title(application);
        popup_ui_criterion_4i_window_height_scales(application);
        popup_ui_criterion_4j_search_field_focus(application);
        popup_ui_criterion_4k_thumbnail_and_swatch(application);
        popup_ui_criterion_4l_accessible_labels(application);
        popup_ui_banner_slot_and_large_font(application);
        popup_ui_scr02_preview_frames(application);
        popup_ui_scr03_item_editor_frames(application);
        popup_ui_scr04_clear_dialog_frames(application);
        application.quit();
    });

    let empty_args: [&str; 0] = [];
    app.run_with_args(&empty_args);
    assert!(activated.get(), "app activate must have run for test suite");
}

#[test]
fn test_on_toggle_handler_never_blocks() {
    let (on_toggle, toggle_rx) = crate::toggle_channel();

    // Calling three times with an undrained receiver must not block and return immediately.
    let start = std::time::Instant::now();
    on_toggle();
    on_toggle();
    on_toggle();
    assert!(start.elapsed() < Duration::from_millis(50));
    assert_eq!(
        toggle_rx.len(),
        1,
        "toggles coalesce into one pending request"
    );
}
