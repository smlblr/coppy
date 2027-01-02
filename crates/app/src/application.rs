use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use coppy_core::app1::BUS_NAME;
use coppy_core::capture::CaptureOutcome;
use coppy_core::content::TEXT_PLAIN_STORED;
use coppy_core::store::{Store, StoreError};
use coppy_desktop::gnome::capture::subscribe_selection_changed;
use coppy_desktop::gnome::popup::{GnomePopup, PanelAction};
use coppy_desktop::popup::{FocusToken, PopupBackend, PopupPosition, PresentRequest, Target};
use coppy_desktop::store_worker::{Snapshot, StoreWorkerHandle, start_store_worker};
use coppy_desktop::{BridgeState, gnome};
use futures_lite::stream::StreamExt;
use gtk4::gio;
use gtk4::gio::prelude::SettingsExtManual;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use tracing::{info, warn};
use zbus::names::UniqueName;

use crate::banner::{self, BannerInputs, BridgeView};
use crate::bridge_settle::BridgeSettle;
use crate::capture_settings::CaptureSettingsReader;
use crate::popup::banner_view::BannerActions;
use crate::popup::{BackendInvoker, PopupController};
use crate::settings;
use crate::tray::{MenuAction, Tray, TrayEvent};
use crate::welcome::{Welcome, WelcomeActions};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PauseKind {
    DiskFull,
    WriteFailed,
}

/// ADR-018: `App1.TogglePopup` and a re-launch take a paste target only with `cli-paste` on;
/// the tray's own events always do. The gate lives here so its test names the decision.
pub(crate) fn toggle_opening_mints_token(settings: &gio::Settings) -> bool {
    settings.boolean("cli-paste")
}

/// `App1.TogglePopup` and a second launch: the pointer, and a paste target only with
/// `cli-paste` on (ADR-018).
pub(crate) fn toggle_popup_opening(settings: &gio::Settings) -> (Anchor, bool) {
    (Anchor::Default, toggle_opening_mints_token(settings))
}

/// The tray's openings: a panel click at the icon, *Open Coppy* at the pointer, each with a
/// paste target only when gnome-shell is the host (ADR-018 as amended, TASK-3.2.4-R2).
pub(crate) fn tray_opening(event: &TrayEvent) -> Option<(Anchor, bool)> {
    match *event {
        TrayEvent::Activate(x, y, shell) => Some((Anchor::PanelIcon(x, y), shell)),
        TrayEvent::Menu(MenuAction::Open(shell)) => Some((Anchor::PanelIcon(0, 0), shell)),
        _ => None,
    }
}

/// What a panel menu row does, from the dbusmenu or from the extension's button (TASK-3.2.4-R3).
pub(crate) fn apply_menu_action(
    settings: &gio::Settings,
    app: &adw::Application,
    action: MenuAction,
) {
    match action {
        MenuAction::Open(_) => {}
        MenuAction::PauseCapture => {
            // "Ignore next copy" pending is a pause that lifts itself: Pause then makes it a real one.
            let pending =
                settings.boolean("ignore-events") && settings.boolean("ignore-only-next-event");
            let next = pending || !settings.boolean("ignore-events");
            let _ = settings.set_boolean("ignore-only-next-event", false);
            let _ = settings.set_boolean("ignore-events", next);
        }
        MenuAction::IgnoreNext => {
            let paused = settings.boolean("ignore-events");
            if paused && settings.boolean("ignore-only-next-event") {
                let _ = settings.set_boolean("ignore-only-next-event", false);
                let _ = settings.set_boolean("ignore-events", false);
            } else if !paused {
                // The capture path clears this pair after one skip (capture_settings.rs): the
                // first key alone would skip nothing and leave a stale flag behind.
                let _ = settings.set_boolean("ignore-only-next-event", true);
                let _ = settings.set_boolean("ignore-events", true);
            }
        }
        MenuAction::Preferences => app.activate_action("show-preferences", Some(&"".to_variant())),
        MenuAction::Quit => app.activate_action("quit", None),
    }
}

/// What the extension's panel button reports.
enum PanelSignal {
    Icon(coppy_desktop::popup::ShortcutEvent),
    Menu(PanelAction),
}

/// A Copied notification is still about a stored item unless a snapshot newer than the one at
/// capture time lacks it: a Clear published while the item loaded (test review M1, TASK-3.2.1-R2).
/// An older snapshot may simply predate the item, so it does not count.
pub(crate) fn copied_still_current(
    latest: Option<&Snapshot>,
    generation_then: u64,
    id: i64,
) -> bool {
    latest.is_none_or(|snapshot| {
        snapshot.generation <= generation_then || snapshot.rows.iter().any(|row| row.id == id)
    })
}

/// What the app asks of the desktop while no window of its own has the focus.
#[derive(Clone)]
pub enum DesktopSide {
    Gnome(Rc<GnomePopup>),
    #[cfg(feature = "kde")]
    Kde(crate::kde::KdeSide),
}

impl DesktopSide {
    /// The popup's backend for an opening; on KDE the popup has its own.
    fn invoker(&self) -> Option<BackendInvoker> {
        match self {
            Self::Gnome(backend) => Some(BackendInvoker::from_gnome((**backend).clone())),
            #[cfg(feature = "kde")]
            Self::Kde(_) => None,
        }
    }

    /// The window a popup opened without a shortcut pastes into (ADR-015).
    async fn target(&self) -> Option<Target> {
        match self {
            Self::Gnome(backend) => {
                let (token, app_id, wm_class) = backend.focus_target().await?;
                if token == FocusToken(0) {
                    return None;
                }
                Some(Target {
                    token,
                    app_id,
                    wm_class,
                    is_terminal: backend.target_is_terminal(token).await,
                })
            }
            #[cfg(feature = "kde")]
            Self::Kde(side) => side.last_active_target(),
        }
    }

    /// Empties the clipboard without focus (§5.4): zero bytes own it (TASK-3.1.1 case 8g measured it on GNOME).
    pub(crate) async fn empty_clipboard(&self, bridge: &RefCell<BridgeState>) {
        let emptied = match self {
            Self::Gnome(backend) => {
                let bridge_ok = matches!(*bridge.borrow(), BridgeState::Ok { .. });
                !bridge_ok || backend.write_selection(TEXT_PLAIN_STORED, Vec::new()).await
            }
            #[cfg(feature = "kde")]
            Self::Kde(side) => side.empty_clipboard().await,
        };
        if !emptied {
            warn!("clear: emptying the system clipboard was refused");
        }
    }
}

/// A visible popup hides; a hidden one opens with the newest snapshot.
pub(crate) async fn toggle_without_shortcut(
    popup: &PopupController,
    backend: Option<&DesktopSide>,
    settings: &gio::Settings,
    snapshot: Option<Arc<Snapshot>>,
    anchor: Anchor,
    mint_token: bool,
) {
    if popup.window().is_visible() {
        popup.hide();
        return;
    }
    if let Some(snapshot) = snapshot {
        popup.set_snapshot(snapshot);
    }
    open_without_shortcut(popup, backend, settings, anchor, mint_token).await;
}

/// Where a token-less opening puts the popup (TASK-3.2.4-R1, §5.9): a panel click carries the
/// icon's coordinates, the menu's *Open* item and `App1.TogglePopup` carry none — both anchors 0
/// mean the pointer, exactly as `panel-icon` with a (0, 0) anchor is cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Anchor {
    Default,
    PanelIcon(i32, i32),
}

/// Owns [`coppy_core::app1::READY_BUS_NAME`] once the shell's shortcut signal is subscribed. It is
/// only ever a flag for the extension (`C-061`), so a refusal is logged and nothing else.
async fn announce_ready(connection: &zbus::Connection) {
    // check-activation.sh (e) needs a press to land before readiness every time (TASK-5.1.1).
    #[cfg(debug_assertions)]
    if let Some(ms) = std::env::var("COPPY_TEST_READY_DELAY_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
    {
        glib::timeout_future(Duration::from_millis(ms)).await;
    }
    if let Err(err) = connection
        .request_name_with_flags(
            coppy_core::app1::READY_BUS_NAME,
            zbus::fdo::RequestNameFlags::DoNotQueue.into(),
        )
        .await
    {
        warn!("could not announce readiness: {err}");
    }
}

/// How long the panel item waits for the GNOME bridge to take the button (C-077); a session
/// without the extension gets the item after it.
const TRAY_BRIDGE_HOLD: Duration = Duration::from_secs(5);

pub fn is_gnome_session() -> bool {
    is_gnome(&std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default())
}

/// Only an offer that carries a type can be a copy; the bridge also announces a cleared clipboard.
pub fn should_forward(event: &coppy_core::rules::SelectionEvent) -> bool {
    !event.mime_types.is_empty()
}

/// `XDG_CURRENT_DESKTOP` is a colon-separated list (`ubuntu:GNOME`).
pub fn is_gnome(current_desktop: &str) -> bool {
    coppy_desktop::desktop::is_gnome(current_desktop)
}

/// The banner kind for a write failure, from the error's kind only — its `Display` can name a
/// content hash (Phase-1.2 review carry-over (b)).
pub fn pause_kind(error: &StoreError) -> PauseKind {
    match error {
        StoreError::Write { source, .. }
            if source.kind() == std::io::ErrorKind::StorageFull
                || source.raw_os_error() == Some(28) =>
        {
            PauseKind::DiskFull
        }
        _ => PauseKind::WriteFailed,
    }
}

pub struct CoppyApp {
    app: adw::Application,
    bridge_state: Rc<RefCell<BridgeState>>,
    bridge_view: Rc<RefCell<BridgeView>>,
    settled_bridge: Rc<RefCell<BridgeView>>,
    banner_settle: BridgeSettle,
    welcome: Rc<RefCell<Option<Welcome>>>,
    set_aside: Rc<RefCell<Option<PathBuf>>>,
    tray: Rc<RefCell<Option<Tray>>>,
    capture_paused: Rc<RefCell<Option<PauseKind>>>,
    active_worker: Rc<RefCell<Option<StoreWorkerHandle>>>,
    latest_snapshot: Rc<RefCell<Option<Arc<Snapshot>>>>,
    active_unique: Rc<RefCell<Option<UniqueName<'static>>>>,
    popup_controller: Rc<RefCell<Option<PopupController>>>,
    desktop_side: Rc<RefCell<Option<DesktopSide>>>,
    bus: zbus::Connection,
    settings_reader: Rc<CaptureSettingsReader>,
    kwin_link: RefCell<Option<crate::KWinLink>>,
    _hold: gio::ApplicationHoldGuard,
    #[allow(dead_code)]
    data_dir: Option<PathBuf>,
}

impl CoppyApp {
    pub fn new(bus: zbus::Connection, toggle_rx: Option<async_channel::Receiver<()>>) -> Self {
        let gsettings = settings::settings();
        let settings_reader = Rc::new(CaptureSettingsReader::new(gsettings));
        Self::new_with_config(bus, Store::data_dir(), settings_reader, toggle_rx)
    }

    pub fn new_with_config(
        bus: zbus::Connection,
        data_dir: Option<PathBuf>,
        settings_reader: Rc<CaptureSettingsReader>,
        toggle_rx: Option<async_channel::Receiver<()>>,
    ) -> Self {
        // NON_UNIQUE so GApplication does not claim io.github.smlblr.Coppy and collide with zbus (PHASE-0.2-PLAN §4).
        let app = adw::Application::builder()
            .application_id(BUS_NAME)
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();

        // Keep the application alive without an open window (TASK-2.3.2; §5.12)
        let hold_guard = app.hold();

        let popup_controller: Rc<RefCell<Option<PopupController>>> = if gtk4::is_initialized() {
            Rc::new(RefCell::new(Some(PopupController::new(
                &app,
                settings_reader.settings(),
            ))))
        } else {
            Rc::new(RefCell::new(None))
        };
        let desktop_side = Rc::new(RefCell::new(None));

        let data_dir_resolved = data_dir.clone().or_else(Store::data_dir);
        let active_worker: Rc<RefCell<Option<StoreWorkerHandle>>> = Rc::new(RefCell::new(None));
        let latest_snapshot: Rc<RefCell<Option<Arc<Snapshot>>>> = Rc::new(RefCell::new(None));
        let capture_paused = Rc::new(RefCell::new(None));
        let bridge_view = Rc::new(RefCell::new(BridgeView::Transient));
        let settled_bridge = Rc::new(RefCell::new(BridgeView::Transient));
        let banner_settle = BridgeSettle::new(BridgeView::Transient);
        let welcome = Rc::new(RefCell::new(None));
        let notified_item: Rc<Cell<Option<i64>>> = Rc::new(Cell::new(None));
        let set_aside = Rc::new(RefCell::new(None));
        // Bounded: a flooding host cannot grow it; `try_send` drops when full (TASK-3.2.4-R2).
        let (tray_tx, tray_rx) = async_channel::bounded::<TrayEvent>(8);
        let tray = Rc::new(RefCell::new(Some(Tray::new(bus.clone(), tray_tx))));

        // Wire D-Bus App1.TogglePopup channel
        if let Some(toggle_rx) = toggle_rx {
            let popup_ctrl_for_toggle = popup_controller.clone();
            let backend_cell_for_toggle = desktop_side.clone();
            let gsettings_for_toggle = settings_reader.settings().clone();
            let snap_cell_for_toggle = latest_snapshot.clone();
            let ctx = glib::MainContext::ref_thread_default();
            ctx.spawn_local(async move {
                while let Ok(()) = toggle_rx.recv().await {
                    let popup = popup_ctrl_for_toggle.borrow().clone();
                    if let Some(p) = popup {
                        let snapshot = snap_cell_for_toggle.borrow().clone();
                        let backend_opt = backend_cell_for_toggle.borrow().clone();
                        let (anchor, mint) = toggle_popup_opening(&gsettings_for_toggle);
                        toggle_without_shortcut(
                            &p,
                            backend_opt.as_ref(),
                            &gsettings_for_toggle,
                            snapshot,
                            anchor,
                            mint,
                        )
                        .await;
                    }
                }
            });
        }

        let popup_for_tray = popup_controller.clone();
        let backend_for_tray = desktop_side.clone();
        let settings_for_tray = settings_reader.settings().clone();
        let app_for_tray = app.clone();
        let snapshot_for_tray = latest_snapshot.clone();
        glib::MainContext::ref_thread_default().spawn_local(async move {
            while let Ok(event) = tray_rx.recv().await {
                match event {
                    TrayEvent::Activate(..) | TrayEvent::Menu(MenuAction::Open(_)) => {
                        let popup = popup_for_tray.borrow().clone();
                        if let (Some(popup), Some((anchor, mint))) = (popup, tray_opening(&event)) {
                            let snapshot = snapshot_for_tray.borrow().clone();
                            let backend = backend_for_tray.borrow().clone();
                            toggle_without_shortcut(
                                &popup,
                                backend.as_ref(),
                                &settings_for_tray,
                                snapshot,
                                anchor,
                                mint,
                            )
                            .await;
                        }
                    }
                    TrayEvent::SecondaryActivate => {
                        apply_menu_action(
                            &settings_for_tray,
                            &app_for_tray,
                            MenuAction::PauseCapture,
                        );
                    }
                    TrayEvent::Menu(action) => {
                        apply_menu_action(&settings_for_tray, &app_for_tray, action);
                    }
                }
            }
        });

        // SCR-05 is presented from the first activation, once GTK is up and the popup controller
        // exists (TASK-3.2.2-R1): calling it before `run()` returned at `is_initialized()`.
        {
            let app_for_activate = app.clone();
            let welcome_for_activate = welcome.clone();
            let settings_for_activate = settings_reader.clone();
            let bus_for_activate = bus.clone();
            let view_for_activate = bridge_view.clone();
            let presented = Rc::new(Cell::new(false));
            app.connect_activate(move |_| {
                build_ui(&app_for_activate);
                if presented.replace(true) {
                    return;
                }
                present_welcome(
                    &app_for_activate,
                    &welcome_for_activate,
                    &settings_for_activate,
                    &bus_for_activate,
                    &view_for_activate,
                    is_gnome_session(),
                );
            });
        }

        let app_for_startup = app.clone();
        let popup_ctrl_for_startup = popup_controller.clone();
        let gsettings_for_startup = settings_reader.settings().clone();
        let snap_cell_for_startup = latest_snapshot.clone();
        let worker_cell_for_startup = active_worker.clone();
        app.connect_startup(move |_| {
            crate::color_scheme::follow(&gsettings_for_startup);
            crate::autostart::follow(&gsettings_for_startup);
            if popup_ctrl_for_startup.borrow().is_none() && gtk4::is_initialized() {
                let p = PopupController::new(&app_for_startup, &gsettings_for_startup);
                if let Some(ref snap) = *snap_cell_for_startup.borrow() {
                    p.set_snapshot(snap.clone());
                }
                if let Some(ref w) = *worker_cell_for_startup.borrow() {
                    p.set_worker(w.clone());
                    p.set_reader(w.reader().clone());
                }
                *popup_ctrl_for_startup.borrow_mut() = Some(p);
            }
        });

        if let Some(dir) = data_dir_resolved {
            let history_settings = settings_reader.read_history_settings();
            match start_store_worker(dir, history_settings) {
                Ok((worker, receivers)) => {
                    worker.set_pin_alphabet(settings_reader.read_pin_alphabet());
                    // §5.3-A: the OCR thread blocks on the worker's wake; idle it holds no timer.
                    // App tests drive the OCR worker directly; here it would race their store
                    // reads and depend on the host's Tesseract (TASK-3.1.4-R1).
                    if !cfg!(test) {
                        if let Err(error) =
                            crate::ocr_worker::spawn(worker.clone(), receivers.ocr_rx)
                        {
                            warn!("ocr worker failed to start: {error}");
                        }
                    }
                    *active_worker.borrow_mut() = Some(worker.clone());
                    if let Some(ref p) = *popup_controller.borrow() {
                        p.set_worker(worker.clone());
                        p.set_reader(worker.reader().clone());
                    }
                    let snap_rx = receivers.snapshot_rx;
                    let snap_cell = latest_snapshot.clone();
                    let popup_ctrl_for_snap = popup_controller.clone();
                    let tray_for_snap = tray.clone();
                    let bridge_for_snap = settled_bridge.clone();
                    let settings_for_snap = settings_reader.settings().clone();
                    let notified_for_snap = notified_item.clone();
                    let app_for_withdraw = app.clone();
                    let ctx_snap = glib::MainContext::ref_thread_default();
                    let popup_ctrl_for_visible = popup_ctrl_for_snap.clone();
                    ctx_snap.spawn_local(forward_snapshots(
                        snap_rx,
                        snap_cell,
                        move || {
                            popup_ctrl_for_visible
                                .borrow()
                                .as_ref()
                                .is_some_and(|p| p.window().is_visible())
                        },
                        move |snap| {
                            if let Some(ref p) = *popup_ctrl_for_snap.borrow() {
                                p.set_snapshot(snap.clone());
                            }
                        },
                        move |snap| {
                            if let Some(tray) = tray_for_snap.borrow().clone() {
                                tray.update(
                                    &settings_for_snap,
                                    Some(snap),
                                    tray_paused(&bridge_for_snap.borrow(), &settings_for_snap),
                                );
                            }
                            // Clear, Clear all and Delete all publish a snapshot without the
                            // item the notification named; it must leave the desktop's list too.
                            if let Some(id) = notified_for_snap.get() {
                                if !snap.rows.iter().any(|row| row.id == id) {
                                    crate::notify::withdraw(&app_for_withdraw);
                                    notified_for_snap.set(None);
                                }
                            }
                        },
                    ));

                    let set_aside_rx = receivers.set_aside_rx;
                    let set_aside_for_rx = set_aside.clone();
                    let popup_for_aside = popup_controller.clone();
                    let bridge_for_aside = settled_bridge.clone();
                    let paused_for_aside = capture_paused.clone();
                    let actions_for_aside =
                        make_banner_actions(bus.clone(), active_worker.clone(), set_aside.clone());
                    let settings_for_aside = settings_reader.settings().clone();
                    let ctx_aside = glib::MainContext::ref_thread_default();
                    ctx_aside.spawn_local(async move {
                        while let Ok(path) = set_aside_rx.recv().await {
                            *set_aside_for_rx.borrow_mut() = path;
                            apply_banner(
                                &popup_for_aside,
                                &bridge_for_aside,
                                &paused_for_aside,
                                &set_aside_for_rx,
                                &settings_for_aside,
                                &actions_for_aside,
                            );
                        }
                    });

                    let outcome_rx = receivers.capture_rx;
                    let paused_cell = capture_paused.clone();
                    let reader_for_outcomes = settings_reader.clone();
                    let worker_for_notifications = worker.clone();
                    let app_for_notifications = app.clone();
                    let notified_for_outcomes = notified_item.clone();
                    let snapshot_for_notify = latest_snapshot.clone();
                    let popup_for_outcomes = popup_controller.clone();
                    let bridge_for_outcomes = settled_bridge.clone();
                    let set_aside_for_outcomes = set_aside.clone();
                    let settings_for_outcomes = settings_reader.settings().clone();
                    let actions_for_outcomes =
                        make_banner_actions(bus.clone(), active_worker.clone(), set_aside.clone());
                    let ctx_out = glib::MainContext::ref_thread_default();
                    ctx_out.spawn_local(async move {
                        while let Ok((outcome, effect)) = outcome_rx.recv().await {
                            if let Some(eff) = effect {
                                reader_for_outcomes.apply_effect(eff);
                            }
                            let monotonic_us = glib::monotonic_time();
                            match outcome {
                                CaptureOutcome::Stored {
                                    id,
                                    merged,
                                    from_coppy,
                                } => {
                                    if paused_cell.borrow().is_some() {
                                        *paused_cell.borrow_mut() = None;
                                        info!("capture resumed");
                                    }
                                    info!(id, merged, monotonic_us, "clipboard item stored");
                                    if crate::notify::should_notify(
                                        reader_for_outcomes.settings().boolean("notifications"),
                                        merged,
                                        from_coppy,
                                    ) {
                                        let reader = worker_for_notifications.reader().clone();
                                        let app = app_for_notifications.clone();
                                        let notified = notified_for_outcomes.clone();
                                        let epoch = crate::notify::withdraw_epoch();
                                        let latest = snapshot_for_notify.clone();
                                        let generation_then =
                                            latest.borrow().as_ref().map_or(0, |s| s.generation);
                                        glib::spawn_future_local(async move {
                                            let loaded = gio::spawn_blocking(move || {
                                                reader.load_item_blocking(id, false)
                                            })
                                            .await;
                                            let current = copied_still_current(
                                                latest.borrow().as_deref(),
                                                generation_then,
                                                id,
                                            );
                                            if let (true, Ok(Ok(Some(item)))) = (current, loaded) {
                                                if crate::notify::send_copied_since(
                                                    &app,
                                                    epoch,
                                                    &item.title,
                                                ) {
                                                    notified.set(Some(id));
                                                }
                                            }
                                        });
                                    }
                                }
                                CaptureOutcome::Skipped(reason) => {
                                    info!(?reason, monotonic_us, "clipboard event skipped");
                                }
                                CaptureOutcome::Aborted(_) => {
                                    info!(monotonic_us, "clipboard capture aborted (stale)");
                                }
                                CaptureOutcome::Paused(err) => {
                                    let kind = pause_kind(&err);
                                    let is_new = paused_cell.borrow().as_ref() != Some(&kind);
                                    if is_new {
                                        *paused_cell.borrow_mut() = Some(kind);
                                        warn!(kind = err.kind(), "capture paused on write failure");
                                    }
                                }
                            }
                            apply_banner(
                                &popup_for_outcomes,
                                &bridge_for_outcomes,
                                &paused_cell,
                                &set_aside_for_outcomes,
                                &settings_for_outcomes,
                                &actions_for_outcomes,
                            );
                        }
                    });

                    let w_sort = worker.clone();
                    let r_sort = settings_reader.clone();
                    settings_reader
                        .settings()
                        .connect_changed(Some("sort-by"), move |_, _| {
                            w_sort.set_history_settings(r_sort.read_history_settings());
                        });
                    let w_pin = worker.clone();
                    let r_pin = settings_reader.clone();
                    settings_reader
                        .settings()
                        .connect_changed(Some("pin-to"), move |_, _| {
                            w_pin.set_history_settings(r_pin.read_history_settings());
                        });

                    let w_s1 = worker.clone();
                    let r_s1 = settings_reader.clone();
                    settings_reader.settings().connect_changed(
                        Some("pin-shortcut"),
                        move |_, _| {
                            w_s1.set_pin_alphabet(r_s1.read_pin_alphabet());
                        },
                    );
                    let w_s2 = worker.clone();
                    let r_s2 = settings_reader.clone();
                    settings_reader.settings().connect_changed(
                        Some("delete-shortcut"),
                        move |_, _| {
                            w_s2.set_pin_alphabet(r_s2.read_pin_alphabet());
                        },
                    );
                    let w_s3 = worker.clone();
                    let r_s3 = settings_reader.clone();
                    settings_reader.settings().connect_changed(
                        Some("toggle-preview-shortcut"),
                        move |_, _| {
                            w_s3.set_pin_alphabet(r_s3.read_pin_alphabet());
                        },
                    );

                    let w_symbols = worker.clone();
                    settings_reader.settings().connect_changed(
                        Some("show-special-symbols"),
                        move |settings, _| {
                            let show = settings.boolean("show-special-symbols");
                            let worker = w_symbols.clone();
                            glib::MainContext::ref_thread_default().spawn_local(async move {
                                if let Ok(Err(error)) = gio::spawn_blocking(move || {
                                    worker.regenerate_titles_blocking(show)
                                })
                                .await
                                {
                                    warn!(kind = error.kind(), "title regeneration failed");
                                }
                            });
                        },
                    );

                    let popup_for_ignore = popup_controller.clone();
                    let bridge_for_ignore = settled_bridge.clone();
                    let paused_for_ignore = capture_paused.clone();
                    let set_aside_for_ignore = set_aside.clone();
                    let tray_for_ignore = tray.clone();
                    let snapshot_for_ignore = latest_snapshot.clone();
                    let actions_for_ignore =
                        make_banner_actions(bus.clone(), active_worker.clone(), set_aside.clone());
                    settings_reader
                        .settings()
                        .connect_changed(None, move |settings, key| {
                            if key != "ignore-events" && key != "ignore-only-next-event" {
                                return;
                            }
                            apply_banner(
                                &popup_for_ignore,
                                &bridge_for_ignore,
                                &paused_for_ignore,
                                &set_aside_for_ignore,
                                settings,
                                &actions_for_ignore,
                            );
                            refresh_tray_ui(
                                &tray_for_ignore,
                                &bridge_for_ignore,
                                &snapshot_for_ignore,
                                settings,
                            );
                        });

                    let tray_for_panel = tray.clone();
                    settings_reader.settings().connect_changed(
                        Some("show-in-panel"),
                        move |settings, _| {
                            let Some(tray) = tray_for_panel.borrow().clone() else {
                                return;
                            };
                            let show = settings.boolean("show-in-panel");
                            glib::MainContext::ref_thread_default().spawn_local(async move {
                                if show {
                                    tray.serve().await;
                                } else {
                                    tray.stop().await;
                                }
                            });
                        },
                    );
                    for key in ["menu-icon", "show-recent-copy-in-panel", "enabled-types"] {
                        let tray = tray.clone();
                        let bridge = settled_bridge.clone();
                        let snapshot = latest_snapshot.clone();
                        settings_reader.settings().connect_changed(
                            Some(key),
                            move |settings, _| {
                                refresh_tray_ui(&tray, &bridge, &snapshot, settings);
                            },
                        );
                    }

                    *active_worker.borrow_mut() = Some(worker);
                }
                Err(err) => {
                    warn!(kind = err.kind(), "failed to start store worker");
                }
            }
        } else {
            warn!("cannot resolve data directory; store worker not started");
        }

        let bridge_state = Rc::new(RefCell::new(BridgeState::Missing));
        {
            let popup = popup_controller.clone();
            let settled = settled_bridge.clone();
            let settled_for_tray = settled_bridge.clone();
            let paused = capture_paused.clone();
            let aside = set_aside.clone();
            let settings = settings_reader.settings().clone();
            let settings_for_tray = settings_reader.settings().clone();
            let tray = tray.clone();
            let snapshot = latest_snapshot.clone();
            let actions =
                make_banner_actions(bus.clone(), active_worker.clone(), set_aside.clone());
            banner_settle.set_callback(Rc::new(move |view| {
                *settled.borrow_mut() = view;
                apply_banner(&popup, &settled, &paused, &aside, &settings, &actions);
                // The paused glyph follows the same settled view the banner does (M1): reading the
                // raw probe here made the icon lag the banner by the 2 s settle rule.
                refresh_tray_ui(&tray, &settled_for_tray, &snapshot, &settings_for_tray);
            }));
        }
        install_quit_path(
            &app,
            is_gnome_session().then(|| bus.clone()),
            active_worker.clone(),
            settings_reader.clone(),
            desktop_side.clone(),
            bridge_state.clone(),
        );

        {
            let popup = popup_controller.clone();
            let hide_popup: Rc<dyn Fn()> = Rc::new(move || {
                if let Some(popup) = popup.borrow().as_ref() {
                    popup.hide();
                    popup.search_entry().set_text("");
                }
            });
            crate::about::install(&app, hide_popup.clone());
            crate::preferences::install(
                &app,
                settings_reader.settings().clone(),
                Rc::new(crate::preferences::Environment {
                    shortcuts: crate::shortcut_row::ShortcutActions::for_session(&bus),
                    monitors: if gtk4::is_initialized() {
                        crate::preferences::Monitors::from_display()
                    } else {
                        crate::preferences::Monitors::default()
                    },
                    unpinned: {
                        let snapshot = latest_snapshot.clone();
                        Rc::new(move || {
                            snapshot.borrow().as_ref().map_or(0, |snapshot| {
                                snapshot.rows.iter().filter(|row| row.pin.is_none()).count()
                            })
                        })
                    },
                    panel_available: {
                        let tray = tray.clone();
                        Rc::new(move || {
                            tray.borrow()
                                .as_ref()
                                .is_some_and(|tray| tray.panel_available())
                        })
                    },
                    apps: Rc::new(crate::preferences::installed_apps),
                    is_gnome: Rc::new(is_gnome_session),
                    bridge: {
                        let (settled, state) = (settled_bridge.clone(), bridge_state.clone());
                        Rc::new(move || crate::preferences::BridgeStatus {
                            view: settled.borrow().clone(),
                            versions: match &*state.borrow() {
                                BridgeState::Ok {
                                    protocol,
                                    shell_version,
                                } => Some((*protocol, shell_version.clone())),
                                _ => None,
                            },
                        })
                    },
                    bridge_actions: crate::welcome::WelcomeActions::from_connection(&bus),
                    ocr: Rc::new(|| {
                        Box::pin(async {
                            gio::spawn_blocking(|| {
                                crate::ocr_worker::status(
                                    &std::env::var_os("PATH").unwrap_or_default(),
                                )
                            })
                            .await
                            .unwrap_or(crate::ocr_worker::OcrStatus::Off)
                        })
                    }),
                    placement_degraded: {
                        let popup = popup_controller.clone();
                        Rc::new(move || {
                            popup
                                .borrow()
                                .as_ref()
                                .is_some_and(|popup| popup.placement_degraded())
                        })
                    },
                }),
                hide_popup,
            );
        }

        let coppy_app = Self {
            app,
            bridge_state,
            bridge_view,
            settled_bridge,
            banner_settle,
            welcome,
            set_aside,
            tray,
            capture_paused,
            active_worker,
            latest_snapshot,
            active_unique: Rc::new(RefCell::new(None)),
            popup_controller,
            desktop_side,
            bus,
            settings_reader,
            kwin_link: RefCell::new(None),
            _hold: hold_guard,
            data_dir,
        };
        coppy_app.refresh_banner();
        coppy_app.refresh_tray();
        coppy_app.start_tray_if_enabled();
        coppy_app
    }

    #[allow(dead_code)] // Preferences → Appearance reads it in TASK-3.3.3
    pub fn tray_host_available(&self) -> bool {
        self.tray
            .borrow()
            .as_ref()
            .is_some_and(|tray| tray.host_available())
    }

    fn refresh_tray(&self) {
        let Some(tray) = self.tray.borrow().clone() else {
            return;
        };
        let snapshot = self.latest_snapshot.borrow().clone();
        let paused = tray_paused(
            &self.settled_bridge.borrow(),
            self.settings_reader.settings(),
        );
        tray.update(self.settings_reader.settings(), snapshot.as_deref(), paused);
    }

    fn start_tray_if_enabled(&self) {
        if cfg!(test) || !self.settings_reader.settings().boolean("show-in-panel") {
            return;
        }
        let Some(tray) = self.tray.borrow().clone() else {
            return;
        };
        if is_gnome_session() {
            tray.hold_for_bridge();
        }
        glib::MainContext::ref_thread_default().spawn_local(async move {
            tray.serve().await;
            glib::timeout_future(TRAY_BRIDGE_HOLD).await;
            tray.end_hold().await;
        });
    }

    fn refresh_banner(&self) {
        let inputs = BannerInputs {
            bridge: self.settled_bridge.borrow().clone(),
            capture_pause: *self.capture_paused.borrow(),
            set_aside: self.set_aside.borrow().clone(),
            ignore_events: self.settings_reader.settings().boolean("ignore-events"),
        };
        if let Some(popup) = self.popup_controller.borrow().as_ref() {
            popup.apply_banner(
                crate::banner::banner_for(&inputs),
                make_banner_actions(
                    self.bus.clone(),
                    self.active_worker.clone(),
                    self.set_aside.clone(),
                ),
            );
        }
    }

    #[allow(dead_code)]
    pub fn bridge_state(&self) -> Rc<RefCell<BridgeState>> {
        self.bridge_state.clone()
    }

    #[allow(dead_code)]
    pub fn capture_paused(&self) -> Rc<RefCell<Option<PauseKind>>> {
        self.capture_paused.clone()
    }

    #[allow(dead_code)]
    pub fn active_worker(&self) -> Rc<RefCell<Option<StoreWorkerHandle>>> {
        self.active_worker.clone()
    }

    /// The display suite drives the real start path (`activate`).
    #[cfg(test)]
    pub fn application(&self) -> &adw::Application {
        &self.app
    }

    /// The revision's tests drive the panel item through its real bus interface.
    #[cfg(test)]
    pub fn tray_handle(&self) -> Option<crate::tray::Tray> {
        self.tray.borrow().clone()
    }

    #[allow(dead_code)]
    pub fn latest_snapshot(&self) -> Rc<RefCell<Option<Arc<Snapshot>>>> {
        self.latest_snapshot.clone()
    }

    #[allow(dead_code)]
    pub fn popup_controller(&self) -> Rc<RefCell<Option<PopupController>>> {
        if self.popup_controller.borrow().is_none() && gtk4::is_initialized() {
            let p = PopupController::new(&self.app, self.settings_reader.settings());
            if let Some(ref snap) = *self.latest_snapshot.borrow() {
                p.set_snapshot(snap.clone());
            }
            *self.popup_controller.borrow_mut() = Some(p);
        }
        self.popup_controller.clone()
    }

    #[allow(dead_code)]
    pub fn settings_reader(&self) -> Rc<CaptureSettingsReader> {
        self.settings_reader.clone()
    }

    /// Run the bridge health check (TASK-0.3.1) and keep [`Self::bridge_state`] current. The zbus
    /// futures are polled on the GLib main context, so the change handler runs on the GTK side and
    /// M3's banner can bind to the state; nothing touches GTK from a zbus thread.
    /// Serves `App1`'s five methods from the main context (TASK-3.1.2): each channel request is
    /// answered against the snapshot, the reader and the bridge here.
    pub fn serve_app1(&self, rx: async_channel::Receiver<crate::app1_handler::App1Request>) {
        crate::app1_handler::spawn_app1_drain(
            rx,
            crate::app1_handler::App1Service {
                snapshot: self.latest_snapshot.clone(),
                worker: self.active_worker.clone(),
                popup: self.popup_controller.clone(),
                backend: self.desktop_side.clone(),
                bridge_state: self.bridge_state.clone(),
                app: self.app.clone(),
                gsettings: self.settings_reader.settings().clone(),
            },
        );
    }

    /// The served `KWinBridge1`, for the KDE start; `None` off KDE.
    pub fn set_kwin_link(&self, link: Option<crate::KWinLink>) {
        *self.kwin_link.borrow_mut() = link;
    }

    /// Off GNOME the backend is chosen once (ADR-024): KDE Plasma 6 on Wayland, or §15 item 23.
    fn start_other_desktop(&self) {
        let bus = self.bus.clone();
        let view_state = self.bridge_view.clone();
        let banner_settle = self.banner_settle.clone();
        let welcome = self.welcome.clone();
        let active_worker = self.active_worker.clone();
        let settings_reader = self.settings_reader.clone();
        let app = self.app.clone();
        let (popup, snapshot) = (self.popup_controller.clone(), self.latest_snapshot.clone());
        let link = self.kwin_link.borrow_mut().take();
        let desktop_side = self.desktop_side.clone();
        let publish: Rc<dyn Fn(BridgeView)> = {
            let (view_state, welcome) = (view_state.clone(), welcome.clone());
            Rc::new(move |view| {
                *view_state.borrow_mut() = view.clone();
                if let Some(welcome) = welcome.borrow().as_ref() {
                    welcome.set_bridge_view(view.clone());
                    welcome.rescan_shortcut();
                }
                banner_settle.update(view);
            })
        };
        glib::MainContext::ref_thread_default().spawn_local(async move {
            let desktop = coppy_desktop::desktop::detect(&bus).await;
            info!("desktop: {desktop}");
            match desktop {
                coppy_desktop::desktop::Desktop::Unsupported(_) => {
                    publish(BridgeView::Unsupported);
                }
                #[cfg(feature = "kde")]
                coppy_desktop::desktop::Desktop::Kde { .. } => {
                    // Unserved, the script stays unheard (§15 item 24); capture works without it.
                    let link = link.unwrap_or_else(crate::KWinLink::unserved);
                    let worker = active_worker.borrow().clone();
                    let side = crate::kde::start(
                        &bus,
                        link,
                        worker,
                        settings_reader.clone(),
                        publish,
                        popup.borrow().clone(),
                        snapshot,
                    );
                    *desktop_side.borrow_mut() = Some(DesktopSide::Kde(side));
                    present_welcome(&app, &welcome, &settings_reader, &bus, &view_state, true);
                }
                _ => drop((
                    active_worker,
                    settings_reader,
                    app,
                    link,
                    popup,
                    snapshot,
                    desktop_side,
                )),
            }
        });
    }

    pub fn start_bridge_tracking(&self) {
        let is_gnome = is_gnome_session();
        if !is_gnome {
            self.start_other_desktop();
            return;
        }
        info!("desktop: {}", coppy_desktop::desktop::Desktop::Gnome);

        let connection = self.bus.clone();
        let state = self.bridge_state.clone();
        let view_state = self.bridge_view.clone();
        let banner_settle = self.banner_settle.clone();
        let welcome = self.welcome.clone();
        let active_worker = self.active_worker.clone();
        let active_unique = self.active_unique.clone();
        let tray_for_bridge = self.tray.clone();
        let settings_reader = self.settings_reader.clone();
        let popup_ctrl = self.popup_controller.clone();
        let desktop_side = self.desktop_side.clone();
        let gsettings_for_popup = self.settings_reader.settings().clone();
        let app_for_tracking = self.app.clone();
        let snap_for_tracking = self.latest_snapshot.clone();

        let main_ctx = glib::MainContext::ref_thread_default();
        let ctx_for_sub = main_ctx.clone();
        // A screen lock disables and re-enables the extension under the same shell connection, so
        // an old subscription keeps receiving: each bridge change ends the previous ones (2026-10-21).
        let subscriptions: Rc<RefCell<Vec<glib::JoinHandle<()>>>> =
            Rc::new(RefCell::new(Vec::new()));
        let subscriptions_for_track = subscriptions.clone();
        let end_subscriptions = move || {
            for task in subscriptions.borrow_mut().drain(..) {
                task.abort();
            }
        };

        main_ctx.spawn_local(async move {
            let conn_for_track = connection.clone();
            let roots = gnome::XdgRoots::from_env();
            let tracked = gnome::track(&conn_for_track, &roots, move |probe| {
                *state.borrow_mut() = probe.state.clone();
                let view = banner::bridge_view(&probe, is_gnome);
                *view_state.borrow_mut() = view.clone();
                if let Some(welcome) = welcome.borrow().as_ref() {
                    welcome.set_bridge_view(view.clone());
                }
                banner_settle.update(view);
                info!("bridge state: {probe}");

                if !is_gnome {
                    return;
                }

                match (&probe.state, probe.unique_name) {
                    (BridgeState::Ok { .. }, Some(unique)) => {
                        let current_unique = active_unique.borrow().clone();
                        if current_unique.as_ref() == Some(&unique) {
                            return;
                        }
                        *active_unique.borrow_mut() = Some(unique.clone());
                        if let Some(tray) = tray_for_bridge.borrow().as_ref() {
                            tray.set_bridge_owner(Some(unique.clone()));
                        }
                        end_subscriptions();

                        if let Some(ref worker) = *active_worker.borrow() {
                            worker.attach_gnome_reader(connection.clone(), unique.clone());
                            let event_tx = worker.event_sender();
                            let reader_for_events = settings_reader.clone();
                            let conn_for_sub = connection.clone();
                            let unique_for_sub = unique.clone();
                            let task = ctx_for_sub.spawn_local(async move {
                                let stream = match subscribe_selection_changed(
                                    &conn_for_sub,
                                    &unique_for_sub,
                                )
                                .await
                                {
                                    Ok(s) => s,
                                    Err(err) => {
                                        warn!("failed to subscribe to selection changes: {err}");
                                        return;
                                    }
                                };
                                futures_lite::pin!(stream);
                                while let Some(event) = stream.next().await {
                                    // An empty offer is an owner clearing the clipboard (its app
                                    // quit); it must not use up "ignore next copy" (M1 milestone review).
                                    if !should_forward(&event) {
                                        info!("event skipped by should_forward");
                                        continue;
                                    }
                                    event_tx.set_history_settings(
                                        reader_for_events.read_history_settings(),
                                    );
                                    let settings = reader_for_events
                                        .snapshot_for_event(glib::monotonic_time());
                                    if let Err(e) = event_tx.send(event, settings).await {
                                        warn!("event_tx send failed: {e:?}");
                                        break;
                                    }
                                }
                                info!("selection changed stream ended");
                            });
                            subscriptions_for_track.borrow_mut().push(task);
                        }

                        let backend: Rc<GnomePopup> =
                            Rc::new(GnomePopup::new(connection.clone(), unique.clone()));
                        *desktop_side.borrow_mut() = Some(DesktopSide::Gnome(backend.clone()));

                        // The shortcut and the panel button both create the popup on first use.
                        let p_for_shortcut = popup_ctrl.clone();
                        let s_for_shortcut = gsettings_for_popup.clone();
                        let app_for_shortcut = app_for_tracking.clone();
                        let snap_for_shortcut = snap_for_tracking.clone();
                        let worker_for_shortcut = active_worker.clone();
                        let ensure_popup = Rc::new(move || {
                            let mut p_cell = p_for_shortcut.borrow_mut();
                            if p_cell.is_none() && gtk4::is_initialized() {
                                let p = PopupController::new(&app_for_shortcut, &s_for_shortcut);
                                if let Some(ref snap) = *snap_for_shortcut.borrow() {
                                    p.set_snapshot(snap.clone());
                                }
                                if let Some(ref w) = *worker_for_shortcut.borrow() {
                                    p.set_worker(w.clone());
                                    p.set_reader(w.reader().clone());
                                }
                                *p_cell = Some(p);
                            }
                            p_cell.clone()
                        });

                        let b_for_shortcut = backend.clone();
                        let s_for_shortcut = gsettings_for_popup.clone();
                        let snap_for_shortcut = snap_for_tracking.clone();
                        let ensure_for_shortcut = ensure_popup.clone();
                        let ctx_shortcut = ctx_for_sub.clone();
                        let conn_for_ready = connection.clone();
                        let task = ctx_shortcut.spawn_local(async move {
                            let stream = b_for_shortcut.subscribed_shortcut_events().await;
                            info!("shortcut stream subscribed for {unique}");
                            announce_ready(&conn_for_ready).await;
                            futures_lite::pin!(stream);
                            while let Some(event) = stream.next().await {
                                info!("shortcut event received: target={:?}", event.target);
                                let popup = ensure_for_shortcut();
                                if let Some(p) = popup {
                                    if p.window().is_visible() {
                                        p.on_shortcut_activated();
                                    } else {
                                        if let Some(ref snap) = *snap_for_shortcut.borrow() {
                                            p.set_snapshot(snap.clone());
                                        }
                                        p.set_pointer_hint(event.pointer);
                                        p.open_with_target(
                                            Some(BackendInvoker::from_gnome(
                                                (*b_for_shortcut).clone(),
                                            )),
                                            event.target,
                                            true,
                                            &s_for_shortcut,
                                        )
                                        .await;
                                    }
                                }
                            }
                        });

                        subscriptions_for_track.borrow_mut().push(task);

                        let b_for_moved = backend.clone();
                        let s_for_moved = gsettings_for_popup.clone();
                        let p_for_moved = popup_ctrl.clone();
                        let ctx_moved = ctx_for_sub.clone();
                        let task = ctx_moved.spawn_local(async move {
                            let stream = b_for_moved.moved_events();
                            futures_lite::pin!(stream);
                            while let Some((rel_x, rel_y)) = stream.next().await {
                                let _ = s_for_moved.set("window-position", (rel_x, rel_y));
                                let popup = p_for_moved.borrow().clone();
                                if let Some(popup) = popup {
                                    popup.on_window_move(false);
                                }
                            }
                        });
                        subscriptions_for_track.borrow_mut().push(task);

                        // TASK-3.2.4-R3: the extension draws the panel button; its clicks and
                        // menu rows come back as signals from the trusted bridge only.
                        let b_for_panel = backend.clone();
                        let s_for_panel = gsettings_for_popup.clone();
                        let snap_for_panel = snap_for_tracking.clone();
                        let ensure_for_panel = ensure_popup.clone();
                        let app_for_menu = app_for_tracking.clone();
                        let ctx_panel = ctx_for_sub.clone();
                        let task = ctx_panel.spawn_local(async move {
                            // One after the other: see `GnomePopup::panel_streams`.
                            let (icons, menus) = b_for_panel.panel_streams().await;
                            futures_lite::pin!(icons);
                            futures_lite::pin!(menus);
                            loop {
                                let next = futures_lite::future::or(
                                    async { icons.next().await.map(PanelSignal::Icon) },
                                    async { menus.next().await.map(PanelSignal::Menu) },
                                )
                                .await;
                                match next {
                                    Some(PanelSignal::Icon(event)) => {
                                        info!(
                                            "panel icon event received: target={:?}",
                                            event.target
                                        );
                                        if let Some(popup) = ensure_for_panel() {
                                            let snapshot = snap_for_panel.borrow().clone();
                                            toggle_from_panel(
                                                &popup,
                                                Some(&b_for_panel),
                                                &s_for_panel,
                                                snapshot,
                                                event,
                                            )
                                            .await;
                                        }
                                    }
                                    Some(PanelSignal::Menu(action)) => {
                                        let action = match action {
                                            PanelAction::Pause => MenuAction::PauseCapture,
                                            PanelAction::IgnoreNext => MenuAction::IgnoreNext,
                                            PanelAction::Preferences => MenuAction::Preferences,
                                            PanelAction::Quit => MenuAction::Quit,
                                        };
                                        apply_menu_action(&s_for_panel, &app_for_menu, action);
                                    }
                                    None => break,
                                }
                            }
                        });
                        subscriptions_for_track.borrow_mut().push(task);

                        // The state goes out now and after every change; the item leaves the bus
                        // only once the bridge has accepted the button (an older extension
                        // without `SetPanelIcon` keeps the item).
                        if let Some(tray) = tray_for_bridge.borrow().clone() {
                            let b_for_sink = backend.clone();
                            let tray_for_sink = tray.clone();
                            tray.set_panel_sink(Some(Rc::new(move |state| {
                                let backend = b_for_sink.clone();
                                let tray = tray_for_sink.clone();
                                glib::MainContext::ref_thread_default().spawn_local(async move {
                                    let accepted = backend.set_panel_icon(&state).await;
                                    info!(
                                        accepted,
                                        visible = state.visible,
                                        paused = state.paused,
                                        "panel button state pushed"
                                    );
                                    tray.use_bridge_button(accepted).await;
                                });
                            })));
                        }
                    }
                    _ => {
                        end_subscriptions();
                        *active_unique.borrow_mut() = None;
                        if let Some(tray) = tray_for_bridge.borrow().clone() {
                            tray.set_bridge_owner(None);
                            tray.set_panel_sink(None);
                            glib::MainContext::ref_thread_default().spawn_local(async move {
                                tray.use_bridge_button(false).await;
                            });
                        }
                        *desktop_side.borrow_mut() = None;
                        if let Some(ref worker) = *active_worker.borrow() {
                            worker.detach_reader();
                        }
                    }
                }
            })
            .await;

            if let Err(err) = tracked {
                warn!("bridge state tracking stopped: {err}");
            }
        });
    }

    pub fn run(&self) -> glib::ExitCode {
        self.app.run_with_args::<&str>(&[])
    }
}

/// The placement a panel click asks for: the icon's coordinates, or the pointer for (0, 0).
fn request_for(anchor: Anchor, settings: &gio::Settings) -> Option<PresentRequest> {
    match anchor {
        Anchor::Default => None,
        Anchor::PanelIcon(x, y) => {
            let mut request: PresentRequest =
                crate::popup::settings::PopupSettings::from_settings(settings).present_request;
            if (x, y) == (0, 0) {
                request.position = PopupPosition::Cursor;
            } else {
                request.position = PopupPosition::PanelIcon;
                request.anchor = (x, y);
            }
            Some(request)
        }
    }
}

/// A click on the extension's panel button: the extension already minted the paste target, so
/// nothing is asked of the bridge, and the popup opens under the button (TASK-3.2.4-R3).
pub(crate) async fn toggle_from_panel(
    popup: &PopupController,
    backend: Option<&GnomePopup>,
    settings: &gio::Settings,
    snapshot: Option<Arc<Snapshot>>,
    event: coppy_desktop::popup::ShortcutEvent,
) {
    if popup.window().is_visible() {
        popup.hide();
        return;
    }
    if let Some(snapshot) = snapshot {
        popup.set_snapshot(snapshot);
    }
    let (x, y) = event.pointer;
    popup
        .open_with_target_at(
            backend.map(|backend| BackendInvoker::from_gnome(backend.clone())),
            event.target,
            false,
            settings,
            request_for(Anchor::PanelIcon(x, y), settings),
        )
        .await;
}

/// A panel click, the menu's *Open Coppy*, `App1.TogglePopup` or a second launch has no shortcut
/// token: mint one before the popup takes focus (ADR-015, TASK-3.2.4). ADR-018 limits minting to
/// the tray host's own events; `TogglePopup` and a re-launch paste only with `cli-paste` on.
pub(crate) async fn open_without_shortcut(
    popup: &PopupController,
    backend: Option<&DesktopSide>,
    settings: &gio::Settings,
    anchor: Anchor,
    mint_token: bool,
) {
    let mut target = Target {
        token: FocusToken(0),
        app_id: String::new(),
        wm_class: String::new(),
        is_terminal: false,
    };
    if mint_token {
        if let Some(backend) = backend {
            target = backend.target().await.unwrap_or(target);
        }
    }
    let request = request_for(anchor, settings);
    popup
        .open_with_target_at(
            backend.and_then(DesktopSide::invoker),
            target,
            false,
            settings,
            request,
        )
        .await;
}

fn refresh_tray_ui(
    tray: &Rc<RefCell<Option<Tray>>>,
    bridge: &Rc<RefCell<BridgeView>>,
    snapshot: &Rc<RefCell<Option<Arc<Snapshot>>>>,
    settings: &gio::Settings,
) {
    if let Some(tray) = tray.borrow().clone() {
        let snapshot = snapshot.borrow().clone();
        tray.update(
            settings,
            snapshot.as_deref(),
            tray_paused(&bridge.borrow(), settings),
        );
    }
}

pub(crate) fn tray_paused(bridge: &BridgeView, settings: &gio::Settings) -> bool {
    let empty_types = settings.strv("enabled-types").is_empty();
    empty_types
        || banner::capture_off(&BannerInputs {
            bridge: bridge.clone(),
            capture_pause: None,
            set_aside: None,
            ignore_events: settings.boolean("ignore-events"),
        })
}

fn apply_banner(
    popup: &Rc<RefCell<Option<PopupController>>>,
    bridge: &Rc<RefCell<BridgeView>>,
    paused: &Rc<RefCell<Option<PauseKind>>>,
    set_aside: &Rc<RefCell<Option<PathBuf>>>,
    settings: &gio::Settings,
    actions: &BannerActions,
) {
    let inputs = BannerInputs {
        bridge: bridge.borrow().clone(),
        capture_pause: *paused.borrow(),
        set_aside: set_aside.borrow().clone(),
        ignore_events: settings.boolean("ignore-events"),
    };
    if let Some(popup) = popup.borrow().as_ref() {
        popup.apply_banner(crate::banner::banner_for(&inputs), actions.clone());
    }
}

fn make_banner_actions(
    connection: zbus::Connection,
    worker: Rc<RefCell<Option<StoreWorkerHandle>>>,
    set_aside: Rc<RefCell<Option<PathBuf>>>,
) -> BannerActions {
    let enable_connection = connection.clone();
    let logout_connection = connection;
    BannerActions {
        enable: Rc::new(move || {
            let connection = enable_connection.clone();
            glib::MainContext::ref_thread_default().spawn_local(async move {
                if let Err(error) = gnome::enable_extension(&connection).await {
                    warn!(?error, "enabling the GNOME extension failed");
                }
            });
        }),
        logout: Rc::new(move || {
            let connection = logout_connection.clone();
            glib::MainContext::ref_thread_default().spawn_local(async move {
                if let Err(error) = gnome::log_out(&connection).await {
                    warn!(?error, "requesting logout failed");
                }
            });
        }),
        delete: Rc::new(move || {
            let Some(worker) = worker.borrow().clone() else {
                return;
            };
            let set_aside = set_aside.clone();
            glib::MainContext::ref_thread_default().spawn_local(async move {
                match gio::spawn_blocking(move || worker.delete_set_aside_blocking()).await {
                    Ok(Ok(_)) => {
                        *set_aside.borrow_mut() = None;
                    }
                    Ok(Err(error)) => {
                        warn!(kind = error.kind(), "deleting the set-aside history failed");
                    }
                    Err(_) => warn!("deleting the set-aside history failed"),
                }
            });
        }),
    }
}

/// How long a quit waits for the worker's `Clear` before quitting anyway (§5.13 D11).
pub(crate) const QUIT_CLEAR_TIMEOUT: Duration = Duration::from_secs(2);

/// The quit is bounded: a worker that never answers must not keep the app alive.
async fn clear_with_deadline<F, T>(timeout: Duration, work: F) -> Option<T>
where
    F: std::future::Future<Output = T>,
{
    glib::future_with_timeout(timeout, work).await.ok()
}

/// The Quit action, the logout signals and the session manager's end of session share one path:
/// when `clear-on-quit` is on, wait at most two seconds for the worker's `Clear` (pins survive),
/// then quit (TASK-3.2.1, TASK-3.2.1-R2; §5.4, §5.13 D11). A second request quits at once.
fn install_quit_path(
    app: &adw::Application,
    bus: Option<zbus::Connection>,
    worker: Rc<RefCell<Option<StoreWorkerHandle>>>,
    settings: Rc<CaptureSettingsReader>,
    backend: Rc<RefCell<Option<DesktopSide>>>,
    bridge: Rc<RefCell<BridgeState>>,
) {
    let pending = Rc::new(QuitState::default());
    let request: Rc<dyn Fn()> = {
        let app = app.clone();
        let pending = pending.clone();
        let worker = worker.clone();
        let settings = settings.clone();
        let backend = backend.clone();
        let bridge = bridge.clone();
        Rc::new(move || {
            request_quit(
                app.clone(),
                worker.clone(),
                settings.clone(),
                backend.clone(),
                bridge.clone(),
                pending.clone(),
            );
        })
    };
    let action = gio::SimpleAction::new("quit", None);
    let for_action = request.clone();
    action.connect_activate(move |_, _| for_action());
    app.add_action(&action);
    for signal in [
        rustix::process::Signal::TERM.as_raw(),
        rustix::process::Signal::INT.as_raw(),
        rustix::process::Signal::HUP.as_raw(),
    ] {
        let request = request.clone();
        glib::unix_signal_add_local(signal, move || {
            request();
            glib::ControlFlow::Continue
        });
    }
    if let Some(bus) = bus {
        let app = app.clone();
        glib::MainContext::ref_thread_default().spawn_local(serve_session_end(
            app, bus, worker, settings, backend, bridge, pending,
        ));
    }
}

/// `QueryEndSession` clears before it answers: the session manager waits for that answer, the
/// compositor does not (TASK-3.2.1-R2, ADR-019).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn serve_session_end(
    app: adw::Application,
    bus: zbus::Connection,
    worker: Rc<RefCell<Option<StoreWorkerHandle>>>,
    settings: Rc<CaptureSettingsReader>,
    backend: Rc<RefCell<Option<DesktopSide>>>,
    bridge: Rc<RefCell<BridgeState>>,
    state: Rc<QuitState>,
) {
    use crate::session_end::SessionSignal;
    let respond_bus = bus.clone();
    crate::session_end::register_and_watch(bus, BUS_NAME, move |client, signal| {
        let app = app.clone();
        let bus = respond_bus.clone();
        let worker = worker.borrow().clone();
        let settings = settings.clone();
        let backend = backend.clone();
        let bridge = bridge.clone();
        let state = state.clone();
        async move {
            match signal {
                // The clear runs here, where GNOME waits for every client's answer: after
                // `EndSession` it sends `Stop` and ends the compositor without waiting, which
                // cut the clear short once in two live logouts (MC-42, ADR-019).
                SessionSignal::QueryEnd => {
                    if !state.pending.replace(true) {
                        if let (true, Some(worker)) =
                            (settings.settings().boolean("clear-on-quit"), worker)
                        {
                            state.clearing.set(true);
                            clear_for_quit(&app, worker, &settings, &backend, &bridge).await;
                            state.clearing.set(false);
                        }
                    } else {
                        wait_for_clear(&state).await;
                    }
                    crate::session_end::respond(&bus, &client).await;
                }
                SessionSignal::End => {
                    wait_for_clear(&state).await;
                    crate::session_end::respond(&bus, &client).await;
                    quit(&app);
                }
                SessionSignal::Stop => {
                    wait_for_clear(&state).await;
                    quit(&app);
                }
                // A cancelled logout leaves the app running; a later Quit is a first request.
                SessionSignal::Cancel => state.pending.set(false),
            }
        }
    })
    .await;
}

/// Waits, at most `QUIT_CLEAR_TIMEOUT`, for a clear in flight to finish.
async fn wait_for_clear(state: &QuitState) {
    let deadline = std::time::Instant::now() + QUIT_CLEAR_TIMEOUT;
    while state.clearing.get() && std::time::Instant::now() < deadline {
        glib::timeout_future(Duration::from_millis(20)).await;
    }
}

pub(crate) fn request_quit(
    app: adw::Application,
    worker: Rc<RefCell<Option<StoreWorkerHandle>>>,
    settings: Rc<CaptureSettingsReader>,
    backend: Rc<RefCell<Option<DesktopSide>>>,
    bridge: Rc<RefCell<BridgeState>>,
    state: Rc<QuitState>,
) {
    if state.pending.replace(true) {
        // A second request quits at once, unless the first one's clear is still running.
        if !state.clearing.get() {
            quit(&app);
        }
        return;
    }
    if !settings.settings().boolean("clear-on-quit") {
        quit(&app);
        return;
    }
    let Some(worker) = worker.borrow().clone() else {
        warn!("quit: store worker is not running; history not cleared");
        quit(&app);
        return;
    };
    state.clearing.set(true);
    glib::MainContext::ref_thread_default().spawn_local(async move {
        clear_for_quit(&app, worker, &settings, &backend, &bridge).await;
        state.clearing.set(false);
        quit(&app);
    });
}

/// The Copied notification goes whether or not the clear finished in time (TASK-3.2.1-R2).
async fn clear_for_quit(
    app: &adw::Application,
    worker: StoreWorkerHandle,
    settings: &CaptureSettingsReader,
    backend: &RefCell<Option<DesktopSide>>,
    bridge: &RefCell<BridgeState>,
) {
    let work = async move { gio::spawn_blocking(move || worker.clear_blocking()).await };
    let cleared = match clear_with_deadline(QUIT_CLEAR_TIMEOUT, work).await {
        Some(Ok(Ok(_))) => true,
        Some(Ok(Err(error))) => {
            warn!(kind = error.kind(), "quit: clear failed");
            false
        }
        Some(Err(_)) => {
            warn!("quit: clear task failed");
            false
        }
        None => {
            warn!("quit: clear did not finish within 2 s");
            false
        }
    };
    crate::notify::withdraw(app);
    if cleared && settings.settings().boolean("clear-system-clipboard") {
        let backend = backend.borrow().clone();
        if let Some(backend) = backend {
            backend.empty_clipboard(bridge).await;
        }
    }
}

/// `pending`: a quit was asked for; `clearing`: its clear is running and must not be cut short by
/// a second request or by `EndSession` (test review L2, TASK-3.2.1-R2).
#[derive(Default)]
pub(crate) struct QuitState {
    pending: Cell<bool>,
    clearing: Cell<bool>,
}

/// One quit request, recorded so a test can prove the path reached `quit` (TASK-3.2.1-R1).
fn quit(app: &adw::Application) {
    #[cfg(test)]
    QUIT_REQUESTS.with(|count| count.set(count.get() + 1));
    app.quit();
}

#[cfg(test)]
thread_local! {
    pub(crate) static QUIT_REQUESTS: Cell<u32> = const { Cell::new(0) };
}

fn build_ui(_app: &adw::Application) {
    // Startup does not present a window; the popup is presented on shortcut (SCR-01, TASK-2.3.2; §5.12).
}

/// SCR-05: the Welcome window on the first launch. GNOME runs it from `activate`; KDE once the
/// desktop is known to be supported, which is later.
fn present_welcome(
    app: &adw::Application,
    welcome: &Rc<RefCell<Option<Welcome>>>,
    settings_reader: &Rc<CaptureSettingsReader>,
    bus: &zbus::Connection,
    bridge_view: &Rc<RefCell<BridgeView>>,
    supported: bool,
) {
    if !gtk4::is_initialized()
        || !crate::welcome::should_present(
            supported,
            settings_reader.settings().boolean("welcome-shown"),
        )
    {
        return;
    }
    let window = Welcome::new(
        app,
        settings_reader.settings().clone(),
        WelcomeActions::from_connection(bus),
        crate::welcome::ShortcutActions::for_session(bus),
        None,
    );
    window.set_bridge_view(bridge_view.borrow().clone());
    *welcome.borrow_mut() = Some(window.clone());
    window.present();
    // The collision line follows once the scan's file reads finish off the main loop.
    window.rescan_shortcut();
}

/// Keeps only the newest of a burst of snapshots and rebuilds the list from it only while the
/// popup is visible; the opening path reads `latest` (TASK-2.3.1-R1, E1).
async fn forward_snapshots(
    rx: async_channel::Receiver<Arc<Snapshot>>,
    latest: Rc<RefCell<Option<Arc<Snapshot>>>>,
    visible: impl Fn() -> bool,
    rebuild: impl Fn(&Arc<Snapshot>),
    observe: impl Fn(&Arc<Snapshot>),
) {
    while let Ok(mut snap) = rx.recv().await {
        while let Ok(newer) = rx.try_recv() {
            snap = newer;
        }
        if visible() {
            rebuild(&snap);
        }
        *latest.borrow_mut() = Some(snap.clone());
        observe(&snap);
    }
}

#[cfg(test)]
mod quit_tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use coppy_core::clock::SystemClock;
    use coppy_core::content::{Content, NewItem};
    use coppy_core::order::{PinTo, SortBy};
    use coppy_core::store::{History, HistorySettings};
    use gtk4::gio::prelude::SettingsExt;

    fn settings(clear_on_quit: bool) -> gio::Settings {
        let schema = crate::settings::schema();
        let backend = gio::memory_settings_backend_new();
        let settings = gio::Settings::new_full(&schema, Some(&backend), None);
        settings
            .set_boolean("clear-on-quit", clear_on_quit)
            .unwrap();
        settings
    }

    fn seed(dir: &std::path::Path) -> (i64, i64) {
        let mut history = History::open(
            dir,
            SystemClock,
            HistorySettings {
                history_size: 200,
                max_bytes: 1024 * 1_048_576,
                sort_by: SortBy::LastCopiedAt,
                pin_to: PinTo::Top,
            },
        )
        .unwrap();
        let add = |history: &mut History, title: &str, pin: Option<&str>| {
            history
                .add(NewItem {
                    application: None,
                    first_copied_at: 1,
                    last_copied_at: 1,
                    number_of_copies: 1,
                    pin: pin.map(str::to_string),
                    title: title.to_string(),
                    title_is_alias: false,
                    contents: vec![Content {
                        mime_type: "text/plain;charset=utf-8".to_string(),
                        bytes: title.as_bytes().to_vec(),
                    }],
                })
                .unwrap()
                .id
        };
        let unpinned = add(&mut history, "unpinned", None);
        let pinned = add(&mut history, "pinned", Some("a"));
        (unpinned, pinned)
    }

    fn app() -> adw::Application {
        adw::Application::builder()
            .application_id("io.github.smlblr.Coppy.QuitTest")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build()
    }

    fn wait_until(ctx: &glib::MainContext, timeout: Duration, mut done: impl FnMut() -> bool) {
        let deadline = std::time::Instant::now() + timeout;
        while std::time::Instant::now() < deadline {
            ctx.iteration(false);
            if done() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("condition did not hold within {timeout:?}");
    }

    #[test]
    fn clear_on_quit_clears_once_and_keeps_pins() {
        let temp = tempfile::tempdir().unwrap();
        let (unpinned, pinned) = seed(temp.path());
        let (worker, rx) = start_store_worker(
            temp.path().to_path_buf(),
            HistorySettings {
                history_size: 200,
                max_bytes: 1024 * 1_048_576,
                sort_by: SortBy::LastCopiedAt,
                pin_to: PinTo::Top,
            },
        )
        .unwrap();
        rx.snapshot_rx.recv_blocking().unwrap();
        let store = Store::open_in_shared(temp.path()).unwrap();
        let ctx = glib::MainContext::new();
        ctx.with_thread_default(|| {
            request_quit(
                app(),
                Rc::new(RefCell::new(Some(worker.clone()))),
                Rc::new(CaptureSettingsReader::new(settings(true))),
                Rc::new(RefCell::new(None)),
                Rc::new(RefCell::new(BridgeState::Missing)),
                Rc::new(QuitState::default()),
            );
            wait_until(&ctx, Duration::from_secs(3), || {
                let items = store.load_items(false).unwrap();
                items.len() == 1 && items[0].id == pinned
            });
            assert_eq!(store.load_items(false).unwrap()[0].id, pinned);
            assert_ne!(pinned, unpinned);
            let mut published = None;
            wait_until(&ctx, Duration::from_secs(1), || {
                if let Ok(snapshot) = rx.snapshot_rx.try_recv() {
                    published = Some(snapshot);
                    true
                } else {
                    false
                }
            });
            assert_eq!(published.unwrap().rows.len(), 1);
            assert!(
                rx.snapshot_rx.try_recv().is_err(),
                "the quit path published more than one Clear"
            );
        })
        .unwrap();
        worker.stop_and_join();
    }

    #[test]
    fn clear_on_quit_off_leaves_the_history_alone() {
        let temp = tempfile::tempdir().unwrap();
        seed(temp.path());
        let (worker, _rx) = start_store_worker(
            temp.path().to_path_buf(),
            HistorySettings {
                history_size: 200,
                max_bytes: 1024 * 1_048_576,
                sort_by: SortBy::LastCopiedAt,
                pin_to: PinTo::Top,
            },
        )
        .unwrap();
        let store = Store::open_in_shared(temp.path()).unwrap();
        let ctx = glib::MainContext::new();
        ctx.with_thread_default(|| {
            request_quit(
                app(),
                Rc::new(RefCell::new(Some(worker.clone()))),
                Rc::new(CaptureSettingsReader::new(settings(false))),
                Rc::new(RefCell::new(None)),
                Rc::new(RefCell::new(BridgeState::Missing)),
                Rc::new(QuitState::default()),
            );
            wait_for_duration(&ctx, Duration::from_millis(200));
            assert_eq!(store.load_items(false).unwrap().len(), 2);
        })
        .unwrap();
        worker.stop_and_join();
    }

    fn bridge_ok() -> BridgeState {
        BridgeState::Ok {
            protocol: 1,
            shell_version: "50.1".to_string(),
        }
    }

    /// TASK-3.2.1-R1 criterion 4/5: the logout signals reach the same clear-and-quit path.
    #[test]
    fn clear_on_quit_runs_on_each_logout_signal() {
        let _lock = crate::capture_tests::bus_lock();
        for signal in [
            rustix::process::Signal::TERM,
            rustix::process::Signal::INT,
            rustix::process::Signal::HUP,
        ] {
            let temp = tempfile::tempdir().unwrap();
            let (_unpinned, pinned) = seed(temp.path());
            let (worker, _rx) = start_store_worker(
                temp.path().to_path_buf(),
                HistorySettings {
                    history_size: 200,
                    max_bytes: 1024 * 1_048_576,
                    sort_by: SortBy::LastCopiedAt,
                    pin_to: PinTo::Top,
                },
            )
            .unwrap();
            let store = Store::open_in_shared(temp.path()).unwrap();
            // `g_unix_signal_add` attaches to the global default context, not the thread one.
            let ctx = glib::MainContext::default();
            ctx.with_thread_default(|| {
                install_quit_path(
                    &app(),
                    None,
                    Rc::new(RefCell::new(Some(worker.clone()))),
                    Rc::new(CaptureSettingsReader::new(settings(true))),
                    Rc::new(RefCell::new(None)),
                    Rc::new(RefCell::new(BridgeState::Missing)),
                );
                let before = QUIT_REQUESTS.with(std::cell::Cell::get);
                rustix::process::kill_process(rustix::process::getpid(), signal).unwrap();
                // A source from the previous signal is still attached to the default context,
                // so the quit counter alone can answer for the earlier one: wait on both.
                wait_until(&ctx, Duration::from_secs(5), || {
                    store.load_items(false).unwrap().len() == 1
                        && QUIT_REQUESTS.with(std::cell::Cell::get) > before
                });
                let ids: Vec<i64> = store
                    .load_items(false)
                    .unwrap()
                    .into_iter()
                    .map(|item| item.id)
                    .collect();
                assert_eq!(ids, vec![pinned], "{signal:?}: only the pin survives");
            })
            .unwrap();
            worker.stop_and_join();
        }
    }

    /// Criterion 4: with a worker that never answers, the quit still happens in about 2 s.
    #[test]
    fn a_worker_that_never_answers_still_quits_within_the_deadline() {
        let ctx = glib::MainContext::new();
        ctx.with_thread_default(|| {
            let started = std::time::Instant::now();
            let answered = crate::capture_tests::run_on(
                &ctx,
                clear_with_deadline(QUIT_CLEAR_TIMEOUT, std::future::pending::<()>()),
            );
            assert!(answered.is_none(), "a pending clear reported an answer");
            assert!(
                started.elapsed() < Duration::from_millis(2500),
                "the quit waited {:?}",
                started.elapsed()
            );
        })
        .unwrap();
    }

    /// Criterion 3/5: `clear-system-clipboard` empties the clipboard after the clear, and the
    /// Copied notification is withdrawn with the history it named.
    #[test]
    fn clear_on_quit_empties_the_clipboard_only_with_its_key() {
        let _lock = crate::capture_tests::bus_lock();
        for (clear_clipboard, expected_writes) in [(false, 0usize), (true, 1usize)] {
            let (fake_conn, fake) =
                zbus::block_on(crate::capture_tests::setup_fake_bridge_standalone());
            let unique = zbus::names::OwnedUniqueName::try_from(
                fake_conn.unique_name().expect("a unique name").to_string(),
            )
            .expect("unique name")
            .into_inner();
            let app_conn = zbus::block_on(zbus::Connection::session()).unwrap();
            let backend = Rc::new(GnomePopup::new(app_conn, unique));
            let temp = tempfile::tempdir().unwrap();
            seed(temp.path());
            let (worker, _rx) = start_store_worker(
                temp.path().to_path_buf(),
                HistorySettings {
                    history_size: 200,
                    max_bytes: 1024 * 1_048_576,
                    sort_by: SortBy::LastCopiedAt,
                    pin_to: PinTo::Top,
                },
            )
            .unwrap();
            let gsettings = settings(true);
            gsettings
                .set_boolean("clear-system-clipboard", clear_clipboard)
                .unwrap();
            let ctx = glib::MainContext::new();
            ctx.with_thread_default(|| {
                let before = QUIT_REQUESTS.with(std::cell::Cell::get);
                let withdrawn_before = crate::notify::WITHDRAWN.with(std::cell::Cell::get);
                request_quit(
                    app(),
                    Rc::new(RefCell::new(Some(worker.clone()))),
                    Rc::new(CaptureSettingsReader::new(gsettings.clone())),
                    Rc::new(RefCell::new(Some(DesktopSide::Gnome(backend.clone())))),
                    Rc::new(RefCell::new(bridge_ok())),
                    Rc::new(QuitState::default()),
                );
                wait_until(&ctx, Duration::from_secs(5), || {
                    QUIT_REQUESTS.with(std::cell::Cell::get) > before
                });
                assert!(
                    crate::notify::WITHDRAWN.with(std::cell::Cell::get) > withdrawn_before,
                    "the quit clear left the Copied notification behind"
                );
            })
            .unwrap();
            let writes = fake.script.lock().unwrap().writes.clone();
            assert_eq!(
                writes.len(),
                expected_writes,
                "clear-system-clipboard={clear_clipboard}"
            );
            if clear_clipboard {
                assert_eq!(writes[0].1, 0, "the clipboard was written with content");
            }
            worker.stop_and_join();
            zbus::block_on(fake_conn.close()).ok();
        }
    }

    /// TASK-3.2.1-R2 criterion 5: the Copied notification goes even when the clear failed.
    #[test]
    fn a_quit_whose_clear_fails_still_withdraws_the_notification() {
        let temp = tempfile::tempdir().unwrap();
        seed(temp.path());
        let (worker, _rx) = start_store_worker(
            temp.path().to_path_buf(),
            HistorySettings {
                history_size: 200,
                max_bytes: 1024 * 1_048_576,
                sort_by: SortBy::LastCopiedAt,
                pin_to: PinTo::Top,
            },
        )
        .unwrap();
        worker.stop_and_join();
        let ctx = glib::MainContext::new();
        ctx.with_thread_default(|| {
            let before = crate::notify::WITHDRAWN.with(std::cell::Cell::get);
            crate::capture_tests::run_on(
                &ctx,
                clear_for_quit(
                    &app(),
                    worker.clone(),
                    &CaptureSettingsReader::new(settings(true)),
                    &RefCell::new(None),
                    &RefCell::new(BridgeState::Missing),
                ),
            );
            assert!(
                crate::notify::WITHDRAWN.with(std::cell::Cell::get) > before,
                "a failed quit clear left the Copied notification behind"
            );
        })
        .unwrap();
    }

    struct FakeSessionManager;

    #[zbus::interface(name = "org.gnome.SessionManager")]
    impl FakeSessionManager {
        fn register_client(
            &self,
            _app_id: String,
            _startup_id: String,
        ) -> zbus::zvariant::OwnedObjectPath {
            zbus::zvariant::OwnedObjectPath::try_from(FAKE_CLIENT).unwrap()
        }
    }

    const FAKE_CLIENT: &str = "/org/gnome/SessionManager/Client1";

    /// Records, for each `EndSessionResponse`, how many items the store held at that moment.
    struct FakeClient {
        data_dir: std::path::PathBuf,
        responses: Arc<std::sync::Mutex<Vec<usize>>>,
    }

    #[zbus::interface(name = "org.gnome.SessionManager.ClientPrivate")]
    impl FakeClient {
        fn end_session_response(&self, _is_ok: bool, _reason: String) {
            let held = Store::open_in_shared(&self.data_dir)
                .unwrap()
                .load_items(false)
                .unwrap()
                .len();
            self.responses.lock().unwrap().push(held);
        }

        #[zbus(signal)]
        async fn query_end_session(
            emitter: &zbus::object_server::SignalEmitter<'_>,
            flags: u32,
        ) -> zbus::Result<()>;

        #[zbus(signal)]
        async fn end_session(
            emitter: &zbus::object_server::SignalEmitter<'_>,
            flags: u32,
        ) -> zbus::Result<()>;

        #[zbus(signal)]
        async fn stop(emitter: &zbus::object_server::SignalEmitter<'_>) -> zbus::Result<()>;
    }

    /// TASK-3.2.1-R2 criterion 3: a logout clears from the session manager's `EndSession`,
    /// before the answer the session manager waits for, and only with `clear-on-quit` on.
    #[test]
    fn end_session_clears_before_it_answers() {
        let _lock = crate::capture_tests::bus_lock();
        for clear_on_quit in [true, false] {
            let temp = tempfile::tempdir().unwrap();
            seed(temp.path());
            let (worker, _rx) = start_store_worker(
                temp.path().to_path_buf(),
                HistorySettings {
                    history_size: 200,
                    max_bytes: 1024 * 1_048_576,
                    sort_by: SortBy::LastCopiedAt,
                    pin_to: PinTo::Top,
                },
            )
            .unwrap();
            let responses = Arc::new(std::sync::Mutex::new(Vec::new()));
            let sm = zbus::block_on(async {
                zbus::connection::Builder::session()
                    .unwrap()
                    .serve_at(crate::session_end::SM_PATH, FakeSessionManager)
                    .unwrap()
                    .serve_at(
                        FAKE_CLIENT,
                        FakeClient {
                            data_dir: temp.path().to_path_buf(),
                            responses: responses.clone(),
                        },
                    )
                    .unwrap()
                    .name(crate::session_end::SM_NAME)
                    .unwrap()
                    .build()
                    .await
                    .unwrap()
            });
            let app_conn = zbus::block_on(zbus::Connection::session()).unwrap();
            let ctx = glib::MainContext::new();
            ctx.with_thread_default(|| {
                let before = QUIT_REQUESTS.with(std::cell::Cell::get);
                let app = app();
                let worker = Rc::new(RefCell::new(Some(worker.clone())));
                let settings = Rc::new(CaptureSettingsReader::new(settings(clear_on_quit)));
                let conn = app_conn.clone();
                ctx.spawn_local(serve_session_end(
                    app,
                    conn,
                    worker,
                    settings,
                    Rc::new(RefCell::new(None)),
                    Rc::new(RefCell::new(BridgeState::Missing)),
                    Rc::new(QuitState::default()),
                ));
                // Let the registration and the signal subscription land first.
                wait_for_duration(&ctx, Duration::from_millis(300));

                // Security review MEDIUM-1: a peer that is not the session manager sends the same
                // signal on the same path; nothing clears, nothing quits.
                let stranger = zbus::block_on(zbus::Connection::session()).unwrap();
                let forged =
                    zbus::object_server::SignalEmitter::new(&stranger, FAKE_CLIENT).unwrap();
                zbus::block_on(FakeClient::end_session(&forged, 0)).unwrap();
                wait_for_duration(&ctx, Duration::from_millis(300));
                assert!(
                    responses.lock().unwrap().is_empty(),
                    "a forged EndSession was answered"
                );
                assert_eq!(
                    QUIT_REQUESTS.with(std::cell::Cell::get),
                    before,
                    "a forged EndSession quit the app"
                );

                let emitter = zbus::object_server::SignalEmitter::new(&sm, FAKE_CLIENT).unwrap();
                zbus::block_on(FakeClient::query_end_session(&emitter, 0)).unwrap();
                wait_until(&ctx, Duration::from_secs(5), || {
                    responses.lock().unwrap().len() == 1
                });
                // GNOME 50 sends `Stop` right behind `EndSession` (MC-42, 2026-10-29): the first
                // quit must come only after the clear has finished.
                let store = Store::open_in_shared(temp.path()).unwrap();
                zbus::block_on(FakeClient::end_session(&emitter, 0)).unwrap();
                zbus::block_on(FakeClient::stop(&emitter)).unwrap();
                let mut held_at_quit = None;
                wait_until(&ctx, Duration::from_secs(5), || {
                    if held_at_quit.is_none() && QUIT_REQUESTS.with(std::cell::Cell::get) > before {
                        held_at_quit = Some(store.load_items(false).unwrap().len());
                    }
                    held_at_quit.is_some() && responses.lock().unwrap().len() == 2
                });
                let expected = if clear_on_quit { 1 } else { 2 };
                assert_eq!(
                    held_at_quit,
                    Some(expected),
                    "clear-on-quit={clear_on_quit}: items left when the app first quit"
                );
            })
            .unwrap();
            let held = responses.lock().unwrap().clone();
            let expected_after_end = if clear_on_quit { 1 } else { 2 };
            assert_eq!(
                held,
                vec![expected_after_end, expected_after_end],
                "clear-on-quit={clear_on_quit}: items held at each answer"
            );
            worker.stop_and_join();
            zbus::block_on(sm.close()).ok();
            zbus::block_on(app_conn.close()).ok();
        }
    }

    fn wait_for_duration(ctx: &glib::MainContext, duration: Duration) {
        let deadline = std::time::Instant::now() + duration;
        while std::time::Instant::now() < deadline {
            ctx.iteration(false);
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

#[cfg(test)]
mod forward_tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use std::cell::Cell;

    /// TASK-3.2.4-R2 criterion 5: the values the `TogglePopup` call site opens with.
    #[test]
    fn a_toggle_popup_opening_pastes_only_with_cli_paste_on() {
        let schema = crate::settings::schema();
        let backend = gio::memory_settings_backend_new();
        let settings = gio::Settings::new_full(&schema, Some(&backend), None);
        assert_eq!(toggle_popup_opening(&settings), (Anchor::Default, false));
        settings.set_boolean("cli-paste", true).unwrap();
        assert_eq!(toggle_popup_opening(&settings), (Anchor::Default, true));
    }

    /// TASK-3.2.1-R2 criterion 5: a Clear's snapshot, newer than capture time and without the
    /// item, stops the Copied notification; an older snapshot that predates the item does not.
    #[test]
    fn a_copied_notification_waits_for_no_newer_snapshot_without_its_item() {
        let snapshot = |generation, ids: &[i64]| Snapshot {
            generation,
            rows: ids
                .iter()
                .map(|&id| coppy_core::store::Summary {
                    id,
                    title: String::new(),
                    pin: None,
                    application: None,
                    first_copied_at: 1,
                    last_copied_at: 1,
                    number_of_copies: 1,
                    kinds: coppy_core::store::ContentKinds::default(),
                    ocr_text: false,
                })
                .collect(),
        };
        assert!(copied_still_current(None, 0, 7));
        assert!(copied_still_current(Some(&snapshot(3, &[])), 3, 7));
        assert!(copied_still_current(Some(&snapshot(4, &[7])), 3, 7));
        assert!(!copied_still_current(Some(&snapshot(4, &[1])), 3, 7));
    }

    /// TASK-3.2.4-R2 criterion 5: the values the tray call site opens with.
    #[test]
    fn a_tray_opening_pastes_only_when_the_shell_is_the_host() {
        for shell in [false, true] {
            assert_eq!(
                tray_opening(&TrayEvent::Activate(100, 20, shell)),
                Some((Anchor::PanelIcon(100, 20), shell))
            );
            assert_eq!(
                tray_opening(&TrayEvent::Menu(MenuAction::Open(shell))),
                Some((Anchor::PanelIcon(0, 0), shell))
            );
        }
        assert_eq!(tray_opening(&TrayEvent::SecondaryActivate), None);
    }

    fn burst(n: u64) -> async_channel::Receiver<Arc<Snapshot>> {
        let (tx, rx) = async_channel::unbounded();
        for generation in 1..=n {
            tx.try_send(Arc::new(Snapshot {
                generation,
                rows: Vec::new(),
            }))
            .unwrap_or_else(|_| unreachable!());
        }
        rx
    }

    fn run(n: u64, visible: bool) -> (usize, Option<u64>) {
        let latest = Rc::new(RefCell::new(None));
        let rebuilds = Cell::new(0);
        futures_lite::future::block_on(forward_snapshots(
            burst(n),
            latest.clone(),
            || visible,
            |_| rebuilds.set(rebuilds.get() + 1),
            |_| {},
        ));
        let newest = latest.borrow().as_ref().map(|s| s.generation);
        (rebuilds.get(), newest)
    }

    #[test]
    fn a_burst_while_visible_rebuilds_once_from_the_newest() {
        assert_eq!(run(200, true), (1, Some(200)));
    }

    #[test]
    fn a_burst_while_hidden_rebuilds_nothing_and_keeps_the_newest() {
        assert_eq!(run(200, false), (0, Some(200)));
    }
}
