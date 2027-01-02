//! The KDE side of the app (ADR-024): data-control capture and Coppy's script inside KWin, and what
//! their failures mean to the user (§15 items 24 and 26).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use coppy_desktop::kde::bridge::KWinLink;
use coppy_desktop::kde::capture::{self, CaptureStatus};
use coppy_desktop::kde::popup::KdePopup;
use coppy_desktop::kde::script::{self, ScriptStatus};
use coppy_desktop::kde::source::{Clipboard, Offered};
use coppy_desktop::popup::{Combo, PasteOutcome, PopupBackend, Target};
use coppy_desktop::store_worker::{Snapshot, StoreReaderHandle, StoreWorkerHandle};
use futures_lite::StreamExt;
use gtk4::glib;
use gtk4::prelude::*;
use tracing::{info, warn};

use crate::application::should_forward;
use crate::banner::BridgeView;
use crate::capture_settings::CaptureSettingsReader;
use crate::popup::layer::LayerSurface;
use crate::popup::{BackendInvoker, PopupController};

/// What works without a focused window on KDE; each half is absent when it could not start.
#[derive(Clone)]
pub struct KdeSide {
    popup: Option<KdePopup>,
    clipboard: Option<Clipboard>,
}

impl KdeSide {
    pub(crate) fn last_active_target(&self) -> Option<Target> {
        self.popup.as_ref().map(KdePopup::last_active_target)
    }

    /// Every stored type, without a window; `false` while KWin's clipboard is out of reach.
    pub(crate) async fn offer_item(
        &self,
        item: &coppy_core::store::StoredItem,
        reader: StoreReaderHandle,
    ) -> bool {
        self.offer(Offered::item(item, reader)).await
    }

    pub(crate) async fn empty_clipboard(&self) -> bool {
        self.offer(Offered::nothing()).await
    }

    async fn offer(&self, offered: Offered) -> bool {
        match &self.clipboard {
            Some(clipboard) => clipboard.offer(offered).await,
            None => false,
        }
    }

    pub(crate) async fn paste_into_active(
        &self,
        combo_for: impl FnOnce(&Target) -> Combo,
    ) -> PasteOutcome {
        match &self.popup {
            Some(popup) => popup.paste_into_active(combo_for).await,
            None => PasteOutcome::NoTarget,
        }
    }
}

/// Whether each half works; `None` until it has answered once.
#[derive(Debug, Clone, Copy, Default)]
struct Health {
    capture: Option<bool>,
    script: Option<bool>,
}

/// Capture that is off outranks a missing shortcut: copies are being lost (C-103).
fn view(health: Health) -> BridgeView {
    match (health.capture, health.script) {
        (Some(false), _) => BridgeView::KdeCaptureLost,
        (_, Some(false)) => BridgeView::KdeScriptMissing,
        (Some(true), Some(true)) => BridgeView::Ok,
        _ => BridgeView::Transient,
    }
}

/// Reports a change of either half as the one view the banner, Welcome and Preferences read.
#[derive(Clone)]
struct Reporter {
    health: Rc<Cell<Health>>,
    publish: Rc<dyn Fn(BridgeView)>,
}

impl Reporter {
    fn capture(&self, works: bool) {
        let health = Health {
            capture: Some(works),
            ..self.health.get()
        };
        self.set(health);
    }

    fn script(&self, works: bool) {
        let health = Health {
            script: Some(works),
            ..self.health.get()
        };
        self.set(health);
    }

    fn set(&self, health: Health) {
        self.health.set(health);
        (self.publish)(view(health));
    }
}

/// Starts both halves on the main context. Without a store there is no capture to start, and the
/// banner already says why (§15 item 10).
pub(crate) fn start(
    bus: &zbus::Connection,
    link: KWinLink,
    worker: Option<StoreWorkerHandle>,
    settings_reader: Rc<CaptureSettingsReader>,
    publish: Rc<dyn Fn(BridgeView)>,
    popup: Option<PopupController>,
    snapshot: Rc<RefCell<Option<Arc<Snapshot>>>>,
) -> KdeSide {
    let reporter = Reporter {
        health: Rc::default(),
        publish,
    };
    let ctx = glib::MainContext::ref_thread_default();

    let (status_tx, status_rx) = async_channel::unbounded();
    let keeper = script::keep_loaded(
        bus.clone(),
        script::script_path(),
        link.hellos.clone(),
        status_tx,
    );
    ctx.spawn_local(async move {
        if let Err(error) = keeper.await {
            warn!("kwin script: {error}");
        }
    });
    let for_script = reporter.clone();
    ctx.spawn_local(async move {
        while let Ok(status) = status_rx.recv().await {
            match &status {
                ScriptStatus::Running => info!("kwin script: running"),
                ScriptStatus::Missing { why } => warn!("kwin script: not running ({why})"),
            }
            for_script.script(status == ScriptStatus::Running);
        }
    });

    let side = KdeSide {
        popup: popup.as_ref().and_then(|popup| {
            start_popup(
                &ctx,
                popup.clone(),
                &link,
                settings_reader.clone(),
                snapshot,
            )
        }),
        clipboard: worker
            .and_then(|worker| start_capture(&ctx, link, worker, settings_reader, reporter)),
    };
    if let Some(popup) = popup {
        let side = side.clone();
        popup.set_clipboard_emptier(Rc::new(move || {
            let side = side.clone();
            Box::pin(async move { side.empty_clipboard().await })
        }));
    }
    side
}

/// The popup becomes a layer surface, and a press opens it.
fn start_popup(
    ctx: &glib::MainContext,
    popup: PopupController,
    link: &KWinLink,
    settings_reader: Rc<CaptureSettingsReader>,
    snapshot: Rc<RefCell<Option<Arc<Snapshot>>>>,
) -> Option<KdePopup> {
    if !gtk4_layer_shell::is_supported() {
        warn!("kde: KWin offers no layer shell; the popup is a plain window");
        return None;
    }
    let desktop = KdePopup::new(
        Box::new(LayerSurface::new(&popup)),
        link.presses.clone(),
        link.active.clone(),
    );
    popup.set_own_frame(
        Rc::new(desktop.clone()),
        BackendInvoker::from_kde(desktop.clone()),
    );

    let for_moved = desktop.clone();
    let settings = settings_reader.settings().clone();
    ctx.spawn_local(async move {
        let moved = for_moved.moved_events();
        futures_lite::pin!(moved);
        while let Some(rel) = moved.next().await {
            if settings.set("window-position", rel).is_err() {
                warn!("window-position could not be written");
            }
        }
    });

    let for_presses = desktop.clone();
    ctx.spawn_local(async move {
        let events = for_presses.shortcut_events();
        futures_lite::pin!(events);
        while let Some(event) = events.next().await {
            if popup.window().is_visible() {
                popup.on_shortcut_activated();
                continue;
            }
            if let Some(snapshot) = snapshot.borrow().clone() {
                popup.set_snapshot(snapshot);
            }
            popup.set_pointer_hint(event.pointer);
            popup
                .open_with_target(None, event.target, true, settings_reader.settings())
                .await;
        }
    });
    Some(desktop)
}

fn start_capture(
    ctx: &glib::MainContext,
    link: KWinLink,
    worker: StoreWorkerHandle,
    settings_reader: Rc<CaptureSettingsReader>,
    reporter: Reporter,
) -> Option<Clipboard> {
    let capture = match capture::start(link.active) {
        Ok(capture) => capture,
        Err(error) => {
            warn!("kde capture: {error}");
            reporter.capture(false);
            return None;
        }
    };
    let clipboard = capture.clipboard();
    let mut reader = Some(capture.reader());
    let status = capture.status.clone();
    let worker_for_reader = worker.clone();
    ctx.spawn_local(async move {
        while let Ok(status) = status.recv().await {
            match &status {
                CaptureStatus::Attached { global } => {
                    info!("kde capture: bound {global}");
                    // One reader serves every connection the thread makes.
                    if let Some(reader) = reader.take() {
                        worker_for_reader.attach_kde_reader(reader);
                    }
                }
                CaptureStatus::Lost { why } => warn!("kde capture: lost ({why}); retrying"),
            }
            reporter.capture(matches!(status, CaptureStatus::Attached { .. }));
        }
    });
    let event_tx = worker.event_sender();
    ctx.spawn_local(async move {
        while let Ok(event) = capture.events.recv().await {
            if !should_forward(&event) {
                continue;
            }
            event_tx.set_history_settings(settings_reader.read_history_settings());
            let settings = settings_reader.snapshot_for_event(glib::monotonic_time());
            if let Err(error) = event_tx.send(event, settings).await {
                warn!("event_tx send failed: {error:?}");
                break;
            }
        }
        info!("kde capture: event stream ended");
    });
    Some(clipboard)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn health(capture: Option<bool>, script: Option<bool>) -> BridgeView {
        view(Health { capture, script })
    }

    #[test]
    fn capture_lost_outranks_the_missing_script() {
        assert_eq!(health(Some(false), Some(false)), BridgeView::KdeCaptureLost);
        assert_eq!(health(Some(false), None), BridgeView::KdeCaptureLost);
        assert_eq!(
            health(Some(true), Some(false)),
            BridgeView::KdeScriptMissing
        );
        assert_eq!(health(None, Some(false)), BridgeView::KdeScriptMissing);
    }

    #[test]
    fn nothing_is_claimed_before_both_halves_answered() {
        assert_eq!(health(None, None), BridgeView::Transient);
        assert_eq!(health(Some(true), None), BridgeView::Transient);
        assert_eq!(health(Some(true), Some(true)), BridgeView::Ok);
    }

    #[test]
    fn a_reporter_publishes_each_change() {
        let seen: Rc<std::cell::RefCell<Vec<BridgeView>>> = Rc::default();
        let sink = seen.clone();
        let reporter = Reporter {
            health: Rc::default(),
            publish: Rc::new(move |view| sink.borrow_mut().push(view)),
        };
        reporter.script(true);
        reporter.capture(true);
        reporter.capture(false);
        reporter.capture(true);
        assert_eq!(
            *seen.borrow(),
            [
                BridgeView::Transient,
                BridgeView::Ok,
                BridgeView::KdeCaptureLost,
                BridgeView::Ok
            ]
        );
    }
}
