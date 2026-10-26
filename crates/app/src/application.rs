use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use futures_lite::stream::StreamExt;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use linuxxy_core::app1::BUS_NAME;
use linuxxy_core::capture::CaptureOutcome;
use linuxxy_core::store::{Store, StoreError};
use linuxxy_desktop::gnome::capture::subscribe_selection_changed;
use linuxxy_desktop::gnome::popup::GnomePopup;
use linuxxy_desktop::popup::PopupBackend;
use linuxxy_desktop::store_worker::{Snapshot, StoreWorkerHandle, start_store_worker};
use linuxxy_desktop::{BridgeState, gnome};
use tracing::{info, warn};
use zbus::names::UniqueName;

use crate::capture_settings::CaptureSettingsReader;
use crate::popup::{BackendInvoker, PopupController};
use crate::settings;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PauseKind {
    DiskFull,
    WriteFailed,
}

pub fn is_gnome_session() -> bool {
    is_gnome(&std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default())
}

/// Only an offer that carries a type can be a copy; the bridge also announces a cleared clipboard.
pub fn should_forward(event: &linuxxy_core::rules::SelectionEvent) -> bool {
    !event.mime_types.is_empty()
}

/// `XDG_CURRENT_DESKTOP` is a colon-separated list (`ubuntu:GNOME`).
pub fn is_gnome(current_desktop: &str) -> bool {
    current_desktop
        .split(':')
        .any(|part| part.eq_ignore_ascii_case("gnome"))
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

pub struct LinuxxyApp {
    app: adw::Application,
    bridge_state: Rc<RefCell<BridgeState>>,
    capture_paused: Rc<RefCell<Option<PauseKind>>>,
    active_worker: Rc<RefCell<Option<StoreWorkerHandle>>>,
    latest_snapshot: Rc<RefCell<Option<Arc<Snapshot>>>>,
    active_unique: Rc<RefCell<Option<UniqueName<'static>>>>,
    popup_controller: Rc<RefCell<Option<PopupController>>>,
    popup_backend: Rc<RefCell<Option<Rc<GnomePopup>>>>,
    bus: zbus::Connection,
    settings_reader: Rc<CaptureSettingsReader>,
    _hold: gio::ApplicationHoldGuard,
    #[allow(dead_code)]
    data_dir: Option<PathBuf>,
}

impl LinuxxyApp {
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
        // NON_UNIQUE so GApplication does not claim io.github.smlblr.Linuxxy and collide with zbus (PHASE-0.2-PLAN §4).
        let app = adw::Application::builder()
            .application_id(BUS_NAME)
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();

        app.connect_activate(build_ui);

        // App actions (§5.10 footer Quit)
        let quit_action = gio::SimpleAction::new("quit", None);
        let app_for_quit = app.clone();
        quit_action.connect_activate(move |_, _| {
            app_for_quit.quit();
        });
        app.add_action(&quit_action);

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
        let popup_backend = Rc::new(RefCell::new(None));

        let data_dir_resolved = data_dir.clone().or_else(Store::data_dir);
        let active_worker: Rc<RefCell<Option<StoreWorkerHandle>>> = Rc::new(RefCell::new(None));
        let latest_snapshot: Rc<RefCell<Option<Arc<Snapshot>>>> = Rc::new(RefCell::new(None));
        let capture_paused = Rc::new(RefCell::new(None));

        // Wire D-Bus App1.TogglePopup channel
        if let Some(toggle_rx) = toggle_rx {
            let popup_ctrl_for_toggle = popup_controller.clone();
            let backend_cell_for_toggle = popup_backend.clone();
            let gsettings_for_toggle = settings_reader.settings().clone();
            let snap_cell_for_toggle = latest_snapshot.clone();
            let ctx = glib::MainContext::ref_thread_default();
            ctx.spawn_local(async move {
                while let Ok(()) = toggle_rx.recv().await {
                    let popup = popup_ctrl_for_toggle.borrow().clone();
                    if let Some(p) = popup {
                        let is_visible = p.window().is_visible();
                        if is_visible {
                            p.hide();
                        } else {
                            if let Some(ref snap) = *snap_cell_for_toggle.borrow() {
                                p.set_snapshot(snap.clone());
                            }
                            let backend_opt = backend_cell_for_toggle.borrow().clone();
                            let gnome_ref: Option<&GnomePopup> = backend_opt.as_deref();
                            p.open(gnome_ref, &gsettings_for_toggle).await;
                        }
                    }
                }
            });
        }

        let app_for_startup = app.clone();
        let popup_ctrl_for_startup = popup_controller.clone();
        let gsettings_for_startup = settings_reader.settings().clone();
        let snap_cell_for_startup = latest_snapshot.clone();
        let worker_cell_for_startup = active_worker.clone();
        app.connect_startup(move |_| {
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
                    let locale = glib::language_names()
                        .first()
                        .map(|name| name.to_string())
                        .unwrap_or_else(|| "en".to_string());
                    // App tests drive the OCR worker directly; here it would race their store
                    // reads and depend on the host's Tesseract (TASK-3.1.4-R1).
                    if !cfg!(test) {
                        if let Err(error) =
                            crate::ocr_worker::spawn(worker.clone(), receivers.ocr_rx, locale)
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
                    ));

                    let outcome_rx = receivers.capture_rx;
                    let paused_cell = capture_paused.clone();
                    let reader_for_outcomes = settings_reader.clone();
                    let ctx_out = glib::MainContext::ref_thread_default();
                    ctx_out.spawn_local(async move {
                        while let Ok((outcome, effect)) = outcome_rx.recv().await {
                            if let Some(eff) = effect {
                                reader_for_outcomes.apply_effect(eff);
                            }
                            let monotonic_us = glib::monotonic_time();
                            match outcome {
                                CaptureOutcome::Stored { id, merged } => {
                                    if paused_cell.borrow().is_some() {
                                        *paused_cell.borrow_mut() = None;
                                        info!("capture resumed");
                                    }
                                    info!(id, merged, monotonic_us, "clipboard item stored");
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

                    *active_worker.borrow_mut() = Some(worker);
                }
                Err(err) => {
                    warn!(kind = err.kind(), "failed to start store worker");
                }
            }
        } else {
            warn!("cannot resolve data directory; store worker not started");
        }

        Self {
            app,
            bridge_state: Rc::new(RefCell::new(BridgeState::Missing)),
            capture_paused,
            active_worker,
            latest_snapshot,
            active_unique: Rc::new(RefCell::new(None)),
            popup_controller,
            popup_backend,
            bus,
            settings_reader,
            _hold: hold_guard,
            data_dir,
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
                backend: self.popup_backend.clone(),
                bridge_state: self.bridge_state.clone(),
                app: self.app.clone(),
                gsettings: self.settings_reader.settings().clone(),
            },
        );
    }

    pub fn start_bridge_tracking(&self) {
        let is_gnome = is_gnome_session();
        if !is_gnome {
            info!(
                desktop = ?std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default(),
                "capture is off on this desktop"
            );
        }

        let connection = self.bus.clone();
        let state = self.bridge_state.clone();
        let active_worker = self.active_worker.clone();
        let active_unique = self.active_unique.clone();
        let settings_reader = self.settings_reader.clone();
        let popup_ctrl = self.popup_controller.clone();
        let popup_backend = self.popup_backend.clone();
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
                                    let settings =
                                        reader_for_events.snapshot_and_consume_ignore_next();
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
                        *popup_backend.borrow_mut() = Some(backend.clone());

                        let p_for_shortcut = popup_ctrl.clone();
                        let b_for_shortcut = backend.clone();
                        let s_for_shortcut = gsettings_for_popup.clone();
                        let app_for_shortcut = app_for_tracking.clone();
                        let snap_for_shortcut = snap_for_tracking.clone();
                        let worker_for_shortcut = active_worker.clone();
                        let ctx_shortcut = ctx_for_sub.clone();
                        let task = ctx_shortcut.spawn_local(async move {
                            info!("shortcut stream subscribed for {unique}");
                            let stream = b_for_shortcut.shortcut_events();
                            futures_lite::pin!(stream);
                            while let Some(event) = stream.next().await {
                                info!("shortcut event received: target={:?}", event.target);
                                let popup = {
                                    let mut p_cell = p_for_shortcut.borrow_mut();
                                    if p_cell.is_none() && gtk4::is_initialized() {
                                        let p = PopupController::new(
                                            &app_for_shortcut,
                                            &s_for_shortcut,
                                        );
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
                                };
                                if let Some(p) = popup {
                                    if p.window().is_visible() {
                                        p.on_shortcut_activated();
                                    } else {
                                        if let Some(ref snap) = *snap_for_shortcut.borrow() {
                                            p.set_snapshot(snap.clone());
                                        }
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
                        let ctx_moved = ctx_for_sub.clone();
                        let task = ctx_moved.spawn_local(async move {
                            let stream = b_for_moved.moved_events();
                            futures_lite::pin!(stream);
                            while let Some((rel_x, rel_y)) = stream.next().await {
                                let _ = s_for_moved.set("window-position", (rel_x, rel_y));
                            }
                        });
                        subscriptions_for_track.borrow_mut().push(task);
                    }
                    _ => {
                        end_subscriptions();
                        *active_unique.borrow_mut() = None;
                        *popup_backend.borrow_mut() = None;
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

fn build_ui(_app: &adw::Application) {
    // Startup does not present a window; the popup is presented on shortcut (SCR-01, TASK-2.3.2; §5.12).
}

/// Keeps only the newest of a burst of snapshots and rebuilds the list from it only while the
/// popup is visible; the opening path reads `latest` (TASK-2.3.1-R1, E1).
async fn forward_snapshots(
    rx: async_channel::Receiver<Arc<Snapshot>>,
    latest: Rc<RefCell<Option<Arc<Snapshot>>>>,
    visible: impl Fn() -> bool,
    rebuild: impl Fn(&Arc<Snapshot>),
) {
    while let Ok(mut snap) = rx.recv().await {
        while let Ok(newer) = rx.try_recv() {
            snap = newer;
        }
        if visible() {
            rebuild(&snap);
        }
        *latest.borrow_mut() = Some(snap);
    }
}

#[cfg(test)]
mod forward_tests {
    use super::*;
    use std::cell::Cell;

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
