//! The loop E2E steps that need a key inside the popup (TASK-2.4.1). A headless shell delivers no
//! keyvals, so `tests/e2e/*.sh` captures through the real app, stops it, and runs this test on
//! the same store; the clipboard is read back through the shell (test source), never in-process.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use coppy_core::select::Modifiers;
use coppy_core::store::Store;
use coppy_desktop::popup::{Combo, FocusToken, PasteOutcome, PresentOutcome, SlideOutcome, Target};
use coppy_desktop::store_worker::{Snapshot, StoreWorkerHandle, start_store_worker};
use gtk4::gdk;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;

use super::ui_tests::{descendants, drain_main_context, press_on, select_id, wait_until};
use super::{BackendInvoker, PopupController};

const TS_DEST: &str = "io.github.smlblr.CoppyTestSource";
const TS_PATH: &str = "/io/github/smlblr/CoppyTestSource";
const TS_IFACE: &str = "io.github.smlblr.CoppyTestSource1";
const MARKER: &str = "application/x-coppy";
const PLAIN: &str = "text/plain;charset=utf-8";

fn result(line: &str) {
    println!("RESULT {line}");
}

/// Async, so the main loop keeps serving our own clipboard while the shell reads it.
fn ts_call(method: &str, args: Option<glib::Variant>) -> glib::Variant {
    ts_try(method, args).expect("test source call")
}

fn ts_try(method: &str, args: Option<glib::Variant>) -> Result<glib::Variant, glib::Error> {
    let out = Rc::new(RefCell::new(None));
    let o = out.clone();
    let method = method.to_string();
    glib::MainContext::default().spawn_local(async move {
        let bus = gio::bus_get_future(gio::BusType::Session).await.unwrap();
        let reply = bus
            .call_future(
                Some(TS_DEST),
                TS_PATH,
                TS_IFACE,
                &method,
                args.as_ref(),
                None,
                gio::DBusCallFlags::NONE,
                5000,
            )
            .await;
        *o.borrow_mut() = Some(reply);
    });
    wait_until("the test source", || out.borrow().is_some());
    out.borrow_mut().take().unwrap()
}

/// The shell is older than 50 (`COPPY_SHELL_MAJOR`, set by the harness): the workarounds for 46 and 48 stay off
/// on 50, where they would hide a regression.
pub(super) fn older_shell() -> bool {
    std::env::var("COPPY_SHELL_MAJOR")
        .ok()
        .and_then(|major| major.parse::<u32>().ok())
        .is_some_and(|major| major < 50)
}

/// The flow runs in headless KWin (`COPPY_DESKTOP`, set by `run.sh`), with `kde-test-source` as the test source.
fn on_kde() -> bool {
    std::env::var("COPPY_DESKTOP").is_ok_and(|desktop| desktop == "kde")
}

/// 46 and 48 give a new window no keyboard focus, and a client without it cannot set the clipboard through
/// GDK: the shell is asked for the focus a desktop gives a popup, retried until the window is listed
/// (TASK-4.3.3, C-072). Bounded, so a shell that never focuses it fails at the assertion that needs it.
pub(super) fn focus_popup(controller: &PopupController) {
    if !older_shell() {
        return;
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while ts_try("FocusWindow", Some(("coppy-popup",).to_variant())).is_err()
        && std::time::Instant::now() < deadline
    {
        drain_main_context(2);
    }
    let window = controller.window();
    while !window.is_active() && std::time::Instant::now() < deadline {
        drain_main_context(2);
    }
}

/// Gives the popup what a user's key press gives it, a serial for its clipboard write (C-091). Bounded, so
/// a shell that never focuses the popup fails at the assertion that needs it.
fn tap_real_key(controller: &PopupController) {
    let window = controller.window();
    let seen = Rc::new(std::cell::Cell::new(false));
    let keys = gtk4::EventControllerKey::new();
    keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
    let s = seen.clone();
    keys.connect_key_released(move |_, _, _, _| s.set(true));
    window.add_controller(keys.clone());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !window.is_active() && std::time::Instant::now() < deadline {
        drain_main_context(2);
    }
    if window.is_active() {
        ts_call("TapShift", None);
        while !seen.get() && std::time::Instant::now() < deadline {
            drain_main_context(2);
        }
    }
    window.remove_controller(&keys);
}

fn shell_mimetypes() -> Vec<String> {
    let reply = ts_call("ClipboardMimetypes", None);
    let (types,): (Vec<String>,) = reply.get().unwrap();
    types
}

/// Empty while the shell's selection does not offer `mime` yet: a write through GDK lands a moment
/// after the click on 46 and 48 (TASK-4.3.3).
fn shell_bytes_once_offered(mime: &str) -> Vec<u8> {
    ts_try("ReadClipboard", Some((mime,).to_variant()))
        .map(|reply| reply.get::<(Vec<u8>,)>().unwrap().0)
        .unwrap_or_default()
}

fn shell_bytes(mime: &str) -> Vec<u8> {
    let reply = ts_call("ReadClipboard", Some((mime,).to_variant()));
    let (bytes,): (Vec<u8>,) = reply.get().unwrap();
    bytes
}

/// What an X11 app gets when it pastes `target` through XWayland (C-032), read asynchronously
/// so this process keeps serving its own clipboard to the compositor meanwhile. KWin offers a selection to
/// X11 only while an X11 window is active, so there the reader has one.
fn xwayland_read(target: &str) -> Vec<u8> {
    let bin = std::env::var("COPPY_X11_SOURCE").expect("COPPY_X11_SOURCE");
    let out = Rc::new(RefCell::new(None));
    let o = out.clone();
    let proc = gio::Subprocess::newv(
        &[
            std::ffi::OsStr::new(&bin),
            if on_kde() { "--read-focused" } else { "--read" }.as_ref(),
            target.as_ref(),
        ],
        gio::SubprocessFlags::STDOUT_PIPE,
    )
    .expect("x11-source --read");
    glib::MainContext::default().spawn_local(async move {
        let (stdout, _) = proc.communicate_future(None).await.expect("communicate");
        *o.borrow_mut() = Some(stdout.map(|b| b.to_vec()).unwrap_or_default());
    });
    wait_until("the XWayland read", || out.borrow().is_some());
    out.borrow_mut().take().unwrap()
}

/// PROJECT-PLAN §4.3: what each stored type is offered as on write-back, plus the marker.
fn expected_offer(stored: &[(String, Vec<u8>)], plain_only: bool) -> BTreeMap<String, Vec<u8>> {
    let mut offer = BTreeMap::new();
    let has_plain = stored.iter().any(|(m, _)| m == PLAIN);
    for (mime, bytes) in stored {
        if plain_only && has_plain && mime != PLAIN && mime != "text/uri-list" {
            continue;
        }
        if !mime.contains('/') {
            continue;
        }
        offer.insert(mime.clone(), bytes.clone());
        match mime.as_str() {
            PLAIN => {
                offer.insert("text/plain".to_string(), bytes.clone());
            }
            "text/rtf" => {
                offer.insert("application/rtf".to_string(), bytes.clone());
            }
            "application/rtf" => {
                offer.insert("text/rtf".to_string(), bytes.clone());
            }
            "text/uri-list" => {
                let uris: Vec<&str> = std::str::from_utf8(bytes)
                    .unwrap()
                    .lines()
                    .map(str::trim_end)
                    .filter(|l| !l.is_empty() && !l.starts_with('#'))
                    .collect();
                let files = format!("copy\n{}", uris.join("\n"));
                offer.insert(
                    "x-special/gnome-copied-files".to_string(),
                    files.into_bytes(),
                );
                offer.insert("application/x-kde-cutselection".to_string(), b"0".to_vec());
            }
            _ => {}
        }
    }
    offer.insert(MARKER.to_string(), Vec::new());
    offer
}

struct Loop {
    controller: PopupController,
    worker: StoreWorkerHandle,
    snapshots: async_channel::Receiver<Arc<Snapshot>>,
    store_dir: PathBuf,
    pastes: Rc<RefCell<Vec<Combo>>>,
}

impl Loop {
    fn new(app: &adw::Application) -> Self {
        let store_dir = PathBuf::from(std::env::var("COPPY_E2E_STORE").expect("COPPY_E2E_STORE"));
        let gsettings = crate::settings::settings();
        let reader = crate::capture_settings::CaptureSettingsReader::new(gsettings.clone());
        let (worker, receivers) =
            start_store_worker(store_dir.clone(), reader.read_history_settings()).expect("worker");
        worker.set_pin_alphabet(reader.read_pin_alphabet());
        let controller = PopupController::new(app, &gsettings);
        #[cfg(feature = "kde")]
        if on_kde() {
            super::layer::LayerSurface::new(&controller);
        }
        controller.set_worker(worker.clone());
        controller.set_reader(worker.reader().clone());
        let this = Self {
            controller,
            worker,
            snapshots: receivers.snapshot_rx,
            store_dir,
            pastes: Rc::new(RefCell::new(Vec::new())),
        };
        this.refresh(|_| true);
        this
    }

    /// Feeds snapshots to the popup until one satisfies `done`, as `application.rs` does.
    fn refresh(&self, mut done: impl FnMut(&Snapshot) -> bool) -> Arc<Snapshot> {
        let mut found = None;
        wait_until("a snapshot", || {
            while let Ok(snapshot) = self.snapshots.try_recv() {
                self.controller.set_snapshot(snapshot.clone());
                if done(&snapshot) {
                    found = Some(snapshot);
                }
            }
            found.is_some()
        });
        drain_main_context(5);
        found.unwrap()
    }

    fn backend(&self) -> BackendInvoker {
        let pastes = self.pastes.clone();
        BackendInvoker {
            present: Rc::new(|_| Box::pin(async { PresentOutcome::Placed })),
            paste: Rc::new(move |_, combo| {
                pastes.borrow_mut().push(combo);
                Box::pin(async { PasteOutcome::Pasted })
            }),
            slide: Rc::new(|_| Box::pin(async { SlideOutcome::Right })),
            work_areas: None,
        }
    }

    fn open(&self, is_terminal: bool) {
        let target = Target {
            token: FocusToken(7),
            app_id: if is_terminal {
                "org.gnome.Ptyxis"
            } else {
                "org.gnome.TextEditor"
            }
            .to_string(),
            wm_class: String::new(),
            is_terminal,
        };
        ts_call("LeaveOverview", None);
        let done = Rc::new(std::cell::Cell::new(false));
        let (c, d, backend) = (self.controller.clone(), done.clone(), self.backend());
        glib::MainContext::default().spawn_local(async move {
            c.open_with_target(Some(backend), target, false, &crate::settings::settings())
                .await;
            d.set(true);
        });
        wait_until("the popup to open", || done.get());
        drain_main_context(5);
        focus_popup(&self.controller);
        tap_real_key(&self.controller);
    }

    fn select(&self, id: i64, mods: Modifiers) {
        select_id(&self.controller, id);
        let done = Rc::new(std::cell::Cell::new(false));
        let (c, d) = (self.controller.clone(), done.clone());
        glib::MainContext::default().spawn_local(async move {
            c.execute_selection(mods).await;
            d.set(true);
        });
        wait_until("the selection", || done.get());
    }

    fn stored(&self, id: i64) -> Vec<(String, Vec<u8>)> {
        let store = Store::open_in_shared(&self.store_dir).unwrap();
        let item = store
            .load_items(false)
            .unwrap()
            .into_iter()
            .find(|i| i.id == id)
            .expect("stored item");
        item.contents
            .iter()
            .map(|c| {
                (
                    c.mime_type.clone(),
                    store.read_content(id, &c.mime_type).unwrap(),
                )
            })
            .collect()
    }

    /// Waits until the shell offers exactly `offer`'s types, then compares every type's bytes.
    fn assert_clipboard(&self, label: &str, offer: &BTreeMap<String, Vec<u8>>) {
        let want: Vec<&String> = offer.keys().collect();
        let mut seen;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            seen = shell_mimetypes();
            seen.sort();
            seen.dedup();
            if seen.iter().collect::<Vec<_>>() == want || std::time::Instant::now() > deadline {
                break;
            }
            drain_main_context(5);
        }
        assert_eq!(
            seen.iter().collect::<Vec<_>>(),
            want,
            "{label}: offered types"
        );
        for (mime, bytes) in offer {
            assert_eq!(&shell_bytes(mime), bytes, "{label}: bytes of {mime}");
        }
        result(&format!("{label} types={} bytes=identical", seen.join(",")));
    }

    fn rows_by_kind(&self, mime: &str) -> Vec<i64> {
        let store = Store::open_in_shared(&self.store_dir).unwrap();
        let mut items = store.load_items(false).unwrap();
        items.sort_by_key(|i| i.id);
        items
            .into_iter()
            .filter(|i| i.contents.iter().any(|c| c.mime_type == mime))
            .map(|i| i.id)
            .collect()
    }

    fn displayed_titles(&self) -> Vec<String> {
        let titles = |store: gio::ListStore| -> Vec<String> {
            (0..store.n_items())
                .filter_map(|i| store.item(i).and_downcast::<super::list::RowObject>())
                .map(|r| r.title())
                .collect()
        };
        let pins = titles(self.controller.pins_store());
        let history = titles(self.controller.history_store());
        if self.controller.0.borrow().pin_to == coppy_core::order::PinTo::Top {
            [pins, history].concat()
        } else {
            [history, pins].concat()
        }
    }
}

fn key_for(c: char) -> gdk::Key {
    let name = match c {
        '\'' => "apostrophe".to_string(),
        '-' => "minus".to_string(),
        '.' => "period".to_string(),
        '/' => "slash".to_string(),
        ';' => "semicolon".to_string(),
        '=' => "equal".to_string(),
        '[' => "bracketleft".to_string(),
        '\\' => "backslash".to_string(),
        ']' => "bracketright".to_string(),
        _ => c.to_string(),
    };
    gdk::Key::from_name(name).expect("key")
}

fn flow_roundtrip(l: &Loop) {
    let mut kinds = 0;
    for (kind, mime) in [
        ("text", PLAIN),
        ("rich", "text/html"),
        ("image", "image/png"),
        ("files", "text/uri-list"),
    ] {
        let ids = l.rows_by_kind(mime);
        let id = *ids
            .first()
            .unwrap_or_else(|| panic!("no {kind} item captured"));
        l.open(false);
        l.select(id, Modifiers::default());
        let stored = l.stored(id);
        l.assert_clipboard(
            &format!("roundtrip {kind} id={id}"),
            &expected_offer(&stored, false),
        );
        if let Some((_, plain)) = stored.iter().find(|(m, _)| m == PLAIN) {
            // xterm asks for UTF8_STRING; the bridge maps it to the plain text (C-032).
            assert_eq!(
                &xwayland_read("UTF8_STRING"),
                plain,
                "{kind}: XWayland UTF8_STRING"
            );
            result(&format!(
                "roundtrip {kind} id={id} xwayland UTF8_STRING=identical"
            ));
        }
        kinds += 1;
    }
    assert_eq!(kinds, 4);
}

fn flow_e2(l: &Loop) {
    let ids = l.rows_by_kind("text/html");
    assert!(
        ids.len() >= 2,
        "E2 needs the Firefox and the Chrome item, got {ids:?}"
    );
    let alt_shift = Modifiers {
        ctrl: false,
        alt: true,
        shift: true,
    };
    for id in ids {
        for (terminal, combo) in [(true, Combo::CtrlShiftInsert), (false, Combo::ShiftInsert)] {
            l.pastes.borrow_mut().clear();
            l.open(terminal);
            l.select(id, alt_shift);
            wait_until("the paste", || !l.pastes.borrow().is_empty());
            assert_eq!(
                *l.pastes.borrow(),
                vec![combo],
                "E2 id={id} terminal={terminal}"
            );
            l.assert_clipboard(
                &format!("e2 id={id} alt+shift terminal={terminal} combo={combo:?}"),
                &expected_offer(&l.stored(id), true),
            );
        }
    }
}

fn flow_e3(l: &Loop) {
    let id = *l.rows_by_kind("image/png").last().expect("an image item");
    let want = std::env::var("COPPY_E2E_E3_TITLE").expect("COPPY_E2E_E3_TITLE");
    l.open(false);
    let title = l
        .displayed_titles()
        .into_iter()
        .find(|t| t.starts_with("Image"))
        .expect("an image row");
    assert_eq!(title, want, "E3 fallback title");
    let window = l.controller.window();
    let max_h = crate::settings::settings().int("image-max-height");
    let mut size = (0, 0);
    wait_until("the row thumbnail", || {
        descendants::<gtk4::Picture>(&window).iter().any(|p| {
            let shown =
                p.has_css_class("row-thumbnail") && p.is_visible() && p.paintable().is_some();
            if shown {
                size = (p.width(), p.height());
            }
            shown && size.0 > 0
        })
    });
    assert!(
        size.0 <= 340 && size.1 <= max_h,
        "thumbnail {size:?} within 340×{max_h}"
    );
    result(&format!(
        "e3 id={id} title={title} thumbnail={}x{} limit=340x{max_h}",
        size.0, size.1
    ));
}

/// E3's OCR half (TASK-3.4.4): the recognised title is what a search finds, and the preview's
/// *Copy text* puts exactly that title on the clipboard (read back through the shell).
fn flow_e3_ocr(l: &Loop) {
    let word = std::env::var("COPPY_E2E_E3_OCR_WORD").expect("COPPY_E2E_E3_OCR_WORD");
    let id = *l.rows_by_kind("image/png").last().expect("an image item");
    l.open(false);
    let entry = l.controller.search_entry();
    entry.set_text(&word);
    wait_until("the search to find the image", || {
        l.controller.history_count() == 1
            && l.displayed_titles()
                .iter()
                .any(|title| title.to_uppercase().contains(&word.to_uppercase()))
    });
    let title = l
        .displayed_titles()
        .into_iter()
        .find(|title| title.to_uppercase().contains(&word.to_uppercase()))
        .expect("the recognised row");
    result(&format!("e3-ocr id={id} search={word} found title={title}"));

    select_id(&l.controller, id);
    l.controller.open_preview();
    let preview = l.controller.0.borrow().preview.clone();
    wait_until("the pane revealed", || {
        preview.revealer().is_child_revealed()
    });
    let button = preview.toolbar_buttons()[0]
        .clone()
        .downcast::<gtk4::Button>()
        .expect("the Copy text button");
    wait_until("the Copy text button", || button.is_visible());
    button.emit_clicked();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let copied = loop {
        let bytes = shell_bytes_once_offered(PLAIN);
        if !bytes.is_empty() {
            break bytes;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "Copy text never reached the shell's clipboard"
        );
        drain_main_context(5);
    };
    assert_eq!(
        String::from_utf8(copied).expect("utf-8"),
        title,
        "Copy text puts the recognised title on the clipboard"
    );
    result(&format!("e3-ocr id={id} copy-text clipboard=title"));
}

/// E10 on KDE (TASK-5.3.4): what the app itself finds in this session becomes §15's text in the banner and in
/// SCR-10's row. Item 23 comes from a build without the `kde` feature, item 24 from a script that is not there.
fn flow_e10_kde(l: &Loop) {
    use crate::banner::{self, BannerInputs, BridgeView};
    let case = std::env::var("COPPY_E10_CASE").expect("COPPY_E10_CASE");
    let bus = futures_lite::future::block_on(zbus::Connection::session()).expect("bus");
    let (view, expected, text, paused) = match case.as_str() {
        "no-backend" => {
            let desktop = futures_lite::future::block_on(coppy_desktop::desktop::detect(&bus));
            result(&format!("e10 {case}: the app finds {desktop}"));
            assert_eq!(
                desktop,
                coppy_desktop::desktop::Desktop::Unsupported(
                    coppy_desktop::desktop::UnsupportedReason::NoKdeBackend
                )
            );
            (
                BridgeView::Unsupported,
                BridgeView::Unsupported,
                "Clipboard capture is off — Coppy needs GNOME or KDE Plasma 6 on Wayland",
                true,
            )
        }
        #[cfg(feature = "kde")]
        "no-script" => {
            let seen = Rc::new(RefCell::new(BridgeView::Transient));
            let sink = seen.clone();
            // Served and named as in the app, so a script that loads would be heard.
            let link = futures_lite::future::block_on(coppy_desktop::kde::bridge::serve(&bus))
                .expect("the bridge");
            futures_lite::future::block_on(bus.request_name("io.github.smlblr.Coppy"))
                .expect("Coppy's name");
            let _side = crate::kde::start(
                &bus,
                link,
                Some(l.worker.clone()),
                Rc::new(crate::capture_settings::CaptureSettingsReader::new(
                    crate::settings::settings(),
                )),
                Rc::new(move |view| *sink.borrow_mut() = view),
                None,
                Rc::default(),
            );
            wait_until("the app to miss its script", || {
                *seen.borrow() == BridgeView::KdeScriptMissing
            });
            let view = seen.borrow().clone();
            (
                view,
                BridgeView::KdeScriptMissing,
                "The Coppy shortcut is unavailable, and copies from ignored apps are recorded — KWin did not load Coppy's script",
                false,
            )
        }
        other => panic!("unknown E10 case on KDE {other}"),
    };
    assert_eq!(view, expected, "E10 {case}: what the app found (§15)");
    let shown = banner::banner_for(&BannerInputs {
        bridge: view.clone(),
        capture_pause: None,
        set_aside: None,
        ignore_events: false,
    })
    .expect("a banner");
    assert_eq!(shown.button, None, "{case}: the banner's button");
    l.open(false);
    l.controller.apply_banner(
        Some(shown),
        crate::popup::banner_view::BannerActions {
            enable: Rc::new(|| {}),
            logout: Rc::new(|| {}),
            delete: Rc::new(|| {}),
        },
    );
    drain_main_context(5);
    let widget = l.controller.banner();
    assert!(widget.is_revealed(), "{case}: the popup banner is shown");
    assert_eq!(widget.title().as_str(), text, "{case}: the banner's text");
    let (row, button) = crate::preferences::bridge_title(&view).expect("SCR-10's row");
    assert_eq!((row.as_str(), button), (text, None), "{case}: SCR-10's row");
    assert_eq!(
        crate::application::tray_paused(&view, &crate::settings::settings()),
        paused,
        "{case}: the panel icon's paused state"
    );
    result(&format!(
        "e10 {case}: popup banner and SCR-10 row=\"{text}\" panel icon paused={paused}"
    ));
}

/// E10 (PROJECT-PLAN §17.2, C-038), one case per headless shell: the real shell's answer to the
/// extension probe becomes the banner, SCR-10's bridge row and the panel icon's paused glyph, read
/// where the app reads them. `Log out now` goes to a recording `org.gnome.SessionManager` stand-in.
fn flow_e10(l: &Loop) {
    use crate::banner::{self, BannerButton, BannerInputs, BridgeView};
    use crate::popup::banner_view::BannerActions;
    let case = std::env::var("COPPY_E10_CASE").expect("COPPY_E10_CASE");
    // An extension copied in once the shell has finished starting is not registered: §15 item 2, on every
    // shell (C-070; C-058's "registers at once" held only for a copy that landed during start-up).
    let (expected, button, english) = match case.as_str() {
        "installed-this-session" => (
            BridgeView::NeedsLogout,
            Some(BannerButton::LogOut),
            "Log out and back in once to finish setup",
        ),
        "not-installed" => (
            BridgeView::NotInstalled,
            None,
            "Clipboard capture is off — the Coppy GNOME extension is not installed. Reinstall it with: sudo apt install --reinstall coppy",
        ),
        "disabled" => (
            BridgeView::Disabled,
            Some(BannerButton::Enable),
            "Clipboard capture is off — the Coppy GNOME extension is turned off",
        ),
        "protocol-skew" => (
            BridgeView::ProtocolSkew { protocol: 3 },
            Some(BannerButton::LogOut),
            "Log out to finish the update",
        ),
        "not-runnable" => (
            BridgeView::OutOfDate,
            None,
            "Clipboard capture is off — the Coppy GNOME extension doesn't support this GNOME version",
        ),
        other => panic!("unknown E10 case {other}"),
    };
    let language = std::env::var("COPPY_E10_LANGUAGE").ok();
    if language.is_some() {
        crate::init_gettext();
    }
    let wanted_text = match &language {
        Some(code) => super::ui_tests::po_msgstr(code, None, english),
        None => english.to_string(),
    };
    let connection = futures_lite::future::block_on(zbus::Connection::session()).expect("bus");
    let roots = coppy_desktop::gnome::XdgRoots::from_env();
    let probe_view = || {
        let probe =
            futures_lite::future::block_on(coppy_desktop::gnome::probe(&connection, &roots));
        banner::bridge_view(&probe, true)
    };
    let mut view = probe_view();
    for _ in 0..75 {
        if view == expected {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
        view = probe_view();
    }
    assert_eq!(view, expected, "E10 {case}: what the shell reported (§15)");
    result(&format!("e10 {case}: the shell's answer is {view:?}"));

    let inputs = BannerInputs {
        bridge: view.clone(),
        capture_pause: None,
        set_aside: None,
        ignore_events: false,
    };
    let shown = banner::banner_for(&inputs).expect("a banner");
    assert_eq!(shown.button, button, "{case}: the banner's button");
    assert_eq!(
        banner::copy(&shown.condition),
        wanted_text,
        "{case}: the banner's copy"
    );

    let logouts = Rc::new(std::cell::Cell::new(0));
    let enables = Rc::new(std::cell::Cell::new(0));
    let actions = BannerActions {
        enable: {
            let (connection, enables) = (connection.clone(), enables.clone());
            Rc::new(move || {
                enables.set(enables.get() + 1);
                let _ = futures_lite::future::block_on(coppy_desktop::gnome::enable_extension(
                    &connection,
                ));
            })
        },
        logout: {
            let (connection, logouts) = (connection.clone(), logouts.clone());
            Rc::new(move || {
                logouts.set(logouts.get() + 1);
                let _ = futures_lite::future::block_on(coppy_desktop::gnome::log_out(&connection));
            })
        },
        delete: Rc::new(|| {}),
    };
    l.open(false);
    l.controller
        .apply_banner(Some(shown.clone()), actions.clone());
    drain_main_context(5);
    let widget = l.controller.banner();
    assert!(widget.is_revealed(), "{case}: the popup banner is shown");
    assert_eq!(
        widget.title().as_str(),
        wanted_text,
        "{case}: the popup banner's text"
    );
    let button_text = widget.button_label().map(|label| label.to_string());
    result(&format!(
        "e10 {case}: popup banner text=\"{}\" button={button_text:?}",
        widget.title()
    ));
    let (row_text, row_button) = crate::preferences::bridge_title(&view).expect("SCR-10's row");
    assert_eq!(
        (row_text.as_str(), row_button),
        (wanted_text.as_str(), button),
        "{case}: SCR-10's row"
    );
    let settings = crate::settings::settings();
    assert!(
        crate::application::tray_paused(&view, &settings)
            == !matches!(view, BridgeView::ProtocolSkew { .. }),
        "{case}: the panel icon's paused state"
    );
    result(&format!(
        "e10 {case}: SCR-10 row=\"{row_text}\" panel icon paused={}",
        crate::application::tray_paused(&view, &settings)
    ));

    match (case.as_str(), &view) {
        ("disabled", _) => {
            // §15's ranking: the row higher in SCR-01's table wins over a pause, a set-aside file
            // and ignored events together.
            let crowded = BannerInputs {
                bridge: BridgeView::Disabled,
                capture_pause: Some(crate::application::PauseKind::DiskFull),
                set_aside: Some(PathBuf::from("/tmp/history.sqlite3.corrupt-1")),
                ignore_events: true,
            };
            assert_eq!(
                banner::banner_for(&crowded).map(|b| b.condition),
                Some(banner::Condition::Disabled),
                "condition 3 wins over 10, 11 and the pause"
            );
            result(&format!(
                "e10 {case}: ranking — condition 3 beats a pause, a set-aside file and ignore-events"
            ));
            widget.emit_by_name::<()>("button-clicked", &[]);
            assert_eq!(enables.get(), 1, "Enable was pressed once");
            let mut after = probe_view();
            for _ in 0..75 {
                if after == BridgeView::Ok {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(200));
                after = probe_view();
            }
            assert_eq!(after, BridgeView::Ok, "Enable brought the bridge up");
            l.controller.apply_banner(None, actions);
            drain_main_context(5);
            assert!(!l.controller.banner().is_revealed(), "the banner left");
            result(&format!(
                "e10 {case}: Enable pressed → the bridge is Ok and the banner left"
            ));
        }
        ("protocol-skew" | "installed-this-session", _) => {
            widget.emit_by_name::<()>("button-clicked", &[]);
            assert_eq!(logouts.get(), 1, "Log out now was pressed once");
            result(&format!(
                "e10 {case}: Log out now pressed once (the stand-in counts the call)"
            ));
        }
        _ => {}
    }
}

fn flow_e4(l: &Loop) {
    let id = *l
        .rows_by_kind("text/uri-list")
        .last()
        .expect("a files item");
    let stored = l.stored(id);
    assert_eq!(
        stored.iter().map(|(m, _)| m.as_str()).collect::<Vec<_>>(),
        vec!["text/uri-list"],
        "E4: only text/uri-list stored (C-009)"
    );
    l.open(false);
    l.select(id, Modifiers::default());
    l.assert_clipboard(&format!("e4 id={id} copy"), &expected_offer(&stored, false));
}

fn text_of(l: &Loop, id: i64) -> Vec<u8> {
    l.stored(id)
        .into_iter()
        .find(|(m, _)| m == PLAIN)
        .expect("plain text")
        .1
}

/// Selects by key and waits until the shell's clipboard holds `want`.
fn key_select(l: &Loop, key: gdk::Key, state: gdk::ModifierType, want: &[u8], label: &str) {
    l.open(false);
    press_on(&l.controller.window(), key, state);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while shell_bytes(PLAIN) != want {
        assert!(
            std::time::Instant::now() < deadline,
            "{label}: clipboard never held the item"
        );
        drain_main_context(5);
    }
    result(&format!("{label} clipboard=item"));
}

fn flow_e7(l: &Loop) {
    let ctrl = gdk::ModifierType::CONTROL_MASK;
    let alt = gdk::ModifierType::ALT_MASK;

    // Alt+P pins the selected row with a random free letter (§5.5).
    l.open(false);
    let first = l
        .controller
        .history_store()
        .item(0)
        .and_downcast::<super::list::RowObject>()
        .unwrap()
        .id();
    select_id(&l.controller, first);
    press_on(&l.controller.window(), gdk::Key::p, alt);
    let snapshot = l.refresh(|s| s.rows.iter().any(|r| r.pin.is_some()));
    let pinned = snapshot.rows.iter().find(|r| r.pin.is_some()).unwrap();
    let letter = pinned.pin.clone().unwrap();
    // Letters and Maccy's symbol keys alike (C-051): the pick is random.
    let alphabet = coppy_core::order::pin_alphabet(&coppy_core::order::DEFAULT_RESERVED_SHORTCUTS);
    assert!(
        letter.chars().count() == 1 && alphabet.contains(&letter.chars().next().unwrap()),
        "pin letter {letter:?}"
    );
    result(&format!("e7 alt+p id={} letter={letter}", pinned.id));
    let pin_text = text_of(l, pinned.id);
    let c = letter.chars().next().unwrap();

    // Set the clipboard to something else first, so the next check sees a change.
    let other = l
        .controller
        .history_store()
        .item(0)
        .and_downcast::<super::list::RowObject>()
        .unwrap()
        .id();
    key_select(
        l,
        gdk::Key::_1,
        ctrl,
        &text_of(l, other),
        "e7 ctrl+1 (reset)",
    );
    key_select(
        l,
        key_for(c),
        ctrl,
        &pin_text,
        &format!("e7 ctrl+{c} copies the pin"),
    );

    assert!(l.pastes.borrow().is_empty(), "ctrl+1 / ctrl+{c} pasted");
    l.pastes.borrow_mut().clear();
    key_select(
        l,
        gdk::Key::_1,
        ctrl,
        &text_of(l, other),
        "e7 ctrl+1 (reset)",
    );
    assert!(l.pastes.borrow().is_empty(), "ctrl+1 pasted");
    key_select(
        l,
        key_for(c),
        alt,
        &pin_text,
        &format!("e7 alt+{c} pastes the pin"),
    );
    wait_until("the pin's paste", || !l.pastes.borrow().is_empty());
    assert_eq!(*l.pastes.borrow(), vec![Combo::ShiftInsert]);

    // 1–9 reach the first nine unpinned rows, never a pin (§5.5).
    l.open(false);
    let unpinned: Vec<i64> = (0..9)
        .map(|i| {
            l.controller
                .history_store()
                .item(i)
                .and_downcast::<super::list::RowObject>()
                .expect("nine unpinned rows")
                .id()
        })
        .collect();
    for (n, id) in unpinned.iter().enumerate().rev() {
        let digit = char::from(b'1' + n as u8);
        key_select(
            l,
            key_for(digit),
            ctrl,
            &text_of(l, *id),
            &format!("e7 ctrl+{digit} → unpinned row {}", n + 1),
        );
    }
}

fn flow_e8(l: &Loop) {
    let want: Vec<String> = std::env::var("COPPY_E2E_EXPECT")
        .expect("COPPY_E2E_EXPECT")
        .split('|')
        .map(str::to_string)
        .collect();
    let case = std::env::var("COPPY_E2E_CASE").unwrap_or_default();
    l.open(false);
    let shown = l.displayed_titles();
    assert_eq!(shown, want, "E8 {case}: the popup's order");
    let short: Vec<String> = shown.iter().map(|t| t.chars().take(28).collect()).collect();
    result(&format!("e8 {case} order={}", short.join(" | ")));
}

/// §14 search compute (TASK-2.4.2): the popup's own debounced search on the fixture store; the
/// `coppy-search` worker logs each compute when `COPPY_DEBUG_TIMING=1`.
/// The everyday words and fragments of the `typical` fixture (C-033).
const MEASURE_QUERIES_TYPICAL: [&str; 10] = [
    "m",
    "deploy",
    "the meeting",
    "https://",
    "src/",
    "café",
    "İstanbul",
    "item 42",
    "zzqqxxjj",
    "#",
];

const MEASURE_QUERIES: [&str; 10] = [
    "a",
    "fox",
    "quick brown",
    "segment-1",
    "Türkçe karakter testi",
    "café",
    "PIN-0001",
    "lazy dog jumps over",
    "zzqqxxjj",
    "Emoji sequence",
];

#[test]
#[ignore = "needs a display and the fixture store: scripts/measure-popup.sh"]
fn popup_measure_search() {
    if !gtk4::is_initialized() {
        let _ = gtk4::init();
        let _ = libadwaita::init();
    }
    let _ = tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .try_init();
    let mode = std::env::var("COPPY_MEASURE_MODE").expect("COPPY_MEASURE_MODE");
    let queries = match std::env::var("COPPY_MEASURE_PROFILE").as_deref() {
        Ok("typical") => MEASURE_QUERIES_TYPICAL,
        _ => MEASURE_QUERIES,
    };
    let runs: usize = std::env::var("COPPY_MEASURE_RUNS")
        .ok()
        .and_then(|r| r.parse().ok())
        .unwrap_or(100);
    let app = adw::Application::builder()
        .application_id("io.github.smlblr.Coppy.MeasureSearch")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    let ran = Rc::new(std::cell::Cell::new(false));
    let r = ran.clone();
    app.connect_activate(move |application| {
        let gsettings = crate::settings::settings();
        gsettings.set_string("search-mode", &mode).unwrap();
        let l = Loop::new(application);
        l.open(false);
        let entry = l.controller.search_entry();
        let search = |c: &PopupController| {
            let s = c.0.borrow();
            (
                s.search_controller.latest_dispatched(),
                s.search_controller.latest_applied(),
            )
        };
        for i in 0..runs {
            let (dispatched, _) = search(&l.controller);
            // set_text clears the field first, which dispatches an instant empty search before the
            // delayed real one; GtkSearchEntry delays `search-changed`, the popup debounces 200 ms.
            let expected = dispatched + if entry.text().is_empty() { 1 } else { 2 };
            entry.set_text(queries[i % queries.len()]);
            wait_until("the search to be dispatched", || {
                search(&l.controller).0 >= expected
            });
            wait_until("its results", || {
                let (d, a) = search(&l.controller);
                a >= d
            });
            assert!(l.controller.window().is_visible(), "the popup stayed open");
        }
        gsettings.reset("search-mode");
        l.controller.window().close();
        l.worker.stop_and_join();
        r.set(true);
        application.quit();
    });
    let no_args: [&str; 0] = [];
    app.run_with_args(&no_args);
    assert!(ran.get());
}

#[test]
#[ignore = "needs the headless shell and a captured store: tests/e2e/run.sh"]
fn popup_loop_e2e() {
    if !gtk4::is_initialized() {
        let _ = gtk4::init();
        let _ = libadwaita::init();
    }
    // The flows check behaviour, not motion: a headless 46 or 48 sends a client no frame while the stage
    // is idle, and a revealer's animation waits for one (TASK-4.3.3).
    if older_shell() {
        gtk4::Settings::default()
            .expect("settings")
            .set_gtk_enable_animations(false);
    }
    let flow = std::env::var("COPPY_E2E_FLOW").expect("COPPY_E2E_FLOW");
    let app = adw::Application::builder()
        .application_id("io.github.smlblr.Coppy.LoopE2e")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    let ran = Rc::new(std::cell::Cell::new(false));
    let r = ran.clone();
    app.connect_activate(move |application| {
        let l = Loop::new(application);
        match flow.as_str() {
            "roundtrip" => flow_roundtrip(&l),
            "e2" => flow_e2(&l),
            "e3" => flow_e3(&l),
            "e3ocr" => flow_e3_ocr(&l),
            "e10" if on_kde() => flow_e10_kde(&l),
            "e10" => flow_e10(&l),
            "e4" => flow_e4(&l),
            "e7" => flow_e7(&l),
            "e8" => flow_e8(&l),
            other => panic!("unknown flow {other}"),
        }
        l.controller.window().close();
        l.worker.stop_and_join();
        r.set(true);
        application.quit();
    });
    let no_args: [&str; 0] = [];
    app.run_with_args(&no_args);
    assert!(ran.get());
}
