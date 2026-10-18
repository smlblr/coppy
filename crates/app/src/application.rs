use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use futures_lite::stream::StreamExt;
use gettextrs::gettext;
use gtk4 as gtk;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use linuxxy_core::app1::BUS_NAME;
use linuxxy_core::capture::CaptureOutcome;
use linuxxy_core::store::{Store, StoreError};
use linuxxy_desktop::gnome::capture::subscribe_selection_changed;
use linuxxy_desktop::store_worker::{Snapshot, StoreWorkerHandle, start_store_worker};
use linuxxy_desktop::{BridgeState, gnome};
use tracing::{info, warn};
use zbus::names::UniqueName;

use crate::capture_settings::CaptureSettingsReader;
use crate::settings;

/// Fixed window title matched by the GNOME Shell bridge extension; never translated (PROJECT-PLAN §5.9).
pub const POPUP_TITLE: &str = "linuxxy-popup";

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
    bus: zbus::Connection,
    settings_reader: Rc<CaptureSettingsReader>,
    #[allow(dead_code)]
    data_dir: Option<PathBuf>,
}

impl LinuxxyApp {
    pub fn new(bus: zbus::Connection) -> Self {
        let gsettings = settings::settings();
        let settings_reader = Rc::new(CaptureSettingsReader::new(gsettings));
        Self::new_with_config(bus, Store::data_dir(), settings_reader)
    }

    pub fn new_with_config(
        bus: zbus::Connection,
        data_dir: Option<PathBuf>,
        settings_reader: Rc<CaptureSettingsReader>,
    ) -> Self {
        // NON_UNIQUE so GApplication does not claim io.github.smlblr.Linuxxy and collide with zbus (PHASE-0.2-PLAN §4).
        let app = adw::Application::builder()
            .application_id(BUS_NAME)
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();

        app.connect_activate(build_ui);

        let data_dir_resolved = data_dir.clone().or_else(Store::data_dir);
        let active_worker = Rc::new(RefCell::new(None));
        let latest_snapshot = Rc::new(RefCell::new(None));
        let capture_paused = Rc::new(RefCell::new(None));

        if let Some(dir) = data_dir_resolved {
            let history_settings = settings_reader.read_history_settings();
            match start_store_worker(dir, history_settings) {
                Ok((worker, receivers)) => {
                    worker.set_pin_alphabet(settings_reader.read_pin_alphabet());
                    let snap_rx = receivers.snapshot_rx;
                    let snap_cell = latest_snapshot.clone();
                    let ctx_snap = glib::MainContext::ref_thread_default();
                    ctx_snap.spawn_local(async move {
                        while let Ok(snap) = snap_rx.recv().await {
                            *snap_cell.borrow_mut() = Some(snap);
                        }
                    });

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
            bus,
            settings_reader,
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
    pub fn settings_reader(&self) -> Rc<CaptureSettingsReader> {
        self.settings_reader.clone()
    }

    /// Run the bridge health check (TASK-0.3.1) and keep [`Self::bridge_state`] current. The zbus
    /// futures are polled on the GLib main context, so the change handler runs on the GTK side and
    /// M3's banner can bind to the state; nothing touches GTK from a zbus thread.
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

        let main_ctx = glib::MainContext::ref_thread_default();
        let ctx_for_sub = main_ctx.clone();

        main_ctx.spawn_local(async move {
            let conn_for_track = connection.clone();
            let tracked = gnome::track(&conn_for_track, move |probe| {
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

                        if let Some(ref worker) = *active_worker.borrow() {
                            worker.attach_gnome_reader(connection.clone(), unique.clone());
                            let event_tx = worker.event_sender();
                            let reader_for_events = settings_reader.clone();
                            let conn_for_sub = connection.clone();
                            let unique_for_sub = unique.clone();
                            ctx_for_sub.spawn_local(async move {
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
                                        continue;
                                    }
                                    event_tx.set_history_settings(
                                        reader_for_events.read_history_settings(),
                                    );
                                    let settings =
                                        reader_for_events.snapshot_and_consume_ignore_next();
                                    if event_tx.send(event, settings).await.is_err() {
                                        break;
                                    }
                                }
                            });
                        }
                    }
                    _ => {
                        *active_unique.borrow_mut() = None;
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
