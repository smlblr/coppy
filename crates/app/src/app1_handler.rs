//! `App1`'s app-side handler (TASK-3.1.2): every method becomes one request on a channel the
//! GTK main context drains, so nothing ever blocks the zbus executor (TASK-2.3.3-R1/R2) and the
//! blocking store calls run on `gio::spawn_blocking`, never the `blocking` pool (ADR-013).

use std::cell::RefCell;
use std::fs::File;
use std::io::Write;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_channel::{Receiver, Sender};
use coppy_core::app1::{App1Error, App1Future, App1Handler, ItemView, resolve_number};
use coppy_core::content::{RTF_NAMES, TEXT_PLAIN_STORED, TEXT_PLAIN_WRITE_BACK_NAMES, URI_LIST};
use coppy_core::store::Summary;
use gtk4::gio;
use gtk4::gio::prelude::SettingsExt;
use gtk4::glib;
use libadwaita as adw;
use tracing::{info, warn};

use crate::popup::PopupController;
use crate::popup::select::send_paste_failed_notification;
use crate::popup::settings::PopupSettings;
use coppy_desktop::BridgeState;
use coppy_desktop::gnome::popup::GnomePopup;

use crate::application::DesktopSide;
use coppy_desktop::popup::{
    FocusToken, PasteDelivery, PopupBackend, Target, choose_combo, deliver_paste,
};
use coppy_desktop::store_worker::{
    ContentLocation, Snapshot, StoreReaderHandle, StoreWorkerHandle,
};

/// `Select`'s no-focus cap: `Meta.SelectionSourceMemory` serves at most 1 MiB (spike S2; the
/// same number the extension refuses above).
const SELECT_MAX_BYTES: i64 = 1_048_576;

/// `ReadContent`'s copy chunk (the pipe buffer is 64 KiB; copy in the same step).
const READ_CHUNK: usize = 64 * 1024;

/// Streams in flight at once; the next call is refused as busy, never queued (TASK-3.1.2-R1).
const MAX_STREAMS: usize = 4;

/// A write that makes no progress this long ends the stream and closes the file (TASK-3.1.2-R1).
const STALL_DEADLINE: Duration = if cfg!(test) {
    Duration::from_secs(2)
} else {
    Duration::from_secs(30)
};

/// The whole stream, however slowly it progresses, ends here (TASK-3.1.2-R2): a peer that accepts
/// one byte every 29 s must not hold a slot forever.
const STREAM_DEADLINE: Duration = if cfg!(test) {
    Duration::from_secs(3)
} else {
    Duration::from_secs(60)
};

/// One pipe write never exceeds POSIX's atomic size; `poll` before each write means a blocking
/// pipe cannot park the stream thread inside `write` (TASK-3.1.2-R2).
const WRITE_CHUNK: usize = 4096;

static ACTIVE_STREAMS: AtomicUsize = AtomicUsize::new(0);

/// One of the `MAX_STREAMS` slots, given back when the stream thread ends.
struct StreamSlot;

impl StreamSlot {
    fn take() -> Option<Self> {
        if ACTIVE_STREAMS.fetch_add(1, Ordering::SeqCst) < MAX_STREAMS {
            Some(Self)
        } else {
            ACTIVE_STREAMS.fetch_sub(1, Ordering::SeqCst);
            None
        }
    }
}

#[cfg(test)]
pub(crate) fn active_streams() -> usize {
    ACTIVE_STREAMS.load(Ordering::SeqCst)
}

impl Drop for StreamSlot {
    fn drop(&mut self) {
        ACTIVE_STREAMS.fetch_sub(1, Ordering::SeqCst);
    }
}

#[cfg(test)]
thread_local! {
    /// The test notification sink: paste-failed notifications this thread sent.
    pub(crate) static PASTE_FAILED_SENT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn notify_paste_failed(service: &App1Service) {
    #[cfg(test)]
    PASTE_FAILED_SENT.with(|sent| sent.set(sent.get() + 1));
    send_paste_failed_notification(&service.app);
}

fn internal(message: &str) -> App1Error {
    App1Error::ZBus(zbus::Error::Failure(message.to_string()))
}

/// One `App1` call, already validated by the service, waiting for the main context's answer.
pub enum App1Request {
    Get {
        number: u32,
        selected: bool,
        reply: Sender<Result<ItemView, App1Error>>,
    },
    Select {
        number: u32,
        paste: bool,
        reply: Sender<Result<String, App1Error>>,
    },
    ReadContent {
        number: u32,
        mime_type: String,
        file: File,
        reply: Sender<Result<u64, App1Error>>,
    },
    Delete {
        number: u32,
        reply: Sender<Result<(), App1Error>>,
    },
    Clear {
        all: bool,
        reply: Sender<Result<(), App1Error>>,
    },
}

/// The zbus-side half: one request per call, one awaited reply (the channel is bounded(1) and
/// used once per call, so the reply is a oneshot without a new dependency).
pub struct App1RequestHandler {
    tx: Sender<App1Request>,
}

pub fn app1_channel() -> (App1RequestHandler, Receiver<App1Request>) {
    let (tx, rx) = async_channel::unbounded();
    (App1RequestHandler { tx }, rx)
}

impl App1RequestHandler {
    fn spawn<T: Send + 'static>(
        &self,
        make: impl FnOnce(Sender<Result<T, App1Error>>) -> App1Request + Send + 'static,
    ) -> App1Future<T> {
        let tx = self.tx.clone();
        Box::pin(async move {
            let (reply_tx, reply_rx) = async_channel::bounded(1);
            tx.send(make(reply_tx))
                .await
                .map_err(|_| internal("app1 handler dropped"))?;
            reply_rx
                .recv()
                .await
                .map_err(|_| internal("app1 reply dropped"))?
        })
    }
}

impl App1Handler for App1RequestHandler {
    fn get(&self, number: u32, selected: bool) -> App1Future<ItemView> {
        self.spawn(move |reply| App1Request::Get {
            number,
            selected,
            reply,
        })
    }

    fn select(&self, number: u32, paste: bool) -> App1Future<String> {
        self.spawn(move |reply| App1Request::Select {
            number,
            paste,
            reply,
        })
    }

    fn read_content(&self, number: u32, mime_type: String, file: File) -> App1Future<u64> {
        self.spawn(move |reply| App1Request::ReadContent {
            number,
            mime_type,
            file,
            reply,
        })
    }

    fn delete(&self, number: u32) -> App1Future<()> {
        self.spawn(move |reply| App1Request::Delete { number, reply })
    }

    fn clear(&self, all: bool) -> App1Future<()> {
        self.spawn(move |reply| App1Request::Clear { all, reply })
    }
}

/// Everything the drain touches, all owned by the GTK main context.
#[derive(Clone)]
pub struct App1Service {
    pub snapshot: Rc<RefCell<Option<Arc<Snapshot>>>>,
    pub worker: Rc<RefCell<Option<StoreWorkerHandle>>>,
    pub popup: Rc<RefCell<Option<PopupController>>>,
    pub backend: Rc<RefCell<Option<DesktopSide>>>,
    pub bridge_state: Rc<RefCell<BridgeState>>,
    pub app: adw::Application,
    pub gsettings: gio::Settings,
}

/// Starts the drain on the main context. Each request is handled in its own task (the channels
/// are the synchronisation), so a slow store read never delays the next call's validation.
pub fn spawn_app1_drain(rx: Receiver<App1Request>, service: App1Service) {
    let ctx = glib::MainContext::ref_thread_default();
    ctx.spawn_local(async move {
        while let Ok(request) = rx.recv().await {
            let service = service.clone();
            glib::spawn_future_local(async move {
                handle(request, &service).await;
            });
        }
    });
}

async fn handle(request: App1Request, service: &App1Service) {
    match request {
        App1Request::Get {
            number,
            selected,
            reply,
        } => {
            let _ = reply.send_blocking(get(service, number, selected).await);
        }
        App1Request::Select {
            number,
            paste,
            reply,
        } => {
            let _ = reply.send_blocking(select(service, number, paste).await);
        }
        App1Request::ReadContent {
            number,
            mime_type,
            file,
            reply,
        } => {
            read_content(service, number, mime_type, file, reply).await;
        }
        App1Request::Delete { number, reply } => {
            let _ = reply.send_blocking(delete(service, number).await);
        }
        App1Request::Clear { all, reply } => {
            let _ = reply.send_blocking(clear(service, all).await);
        }
    }
}

fn rows(service: &App1Service) -> Vec<Summary> {
    service
        .snapshot
        .borrow()
        .as_ref()
        .map(|snapshot| snapshot.rows.clone())
        .unwrap_or_default()
}

/// `selected = true`: the open popup's selected row (§5.6 — TASK-3.1.2's `PopupController`
/// accessor), else the row the popup selects on opening: the first unpinned row. With nothing
/// unpinned the popup has no selection to mirror, so the first row stands in.
fn selected_number(service: &App1Service) -> Result<u32, App1Error> {
    let rows = rows(service);
    let from_popup = service
        .popup
        .borrow()
        .as_ref()
        .and_then(PopupController::selected_item_id);
    if let Some(id) = from_popup {
        if let Some(position) = rows.iter().position(|row| row.id == id) {
            return Ok(position as u32 + 1);
        }
    }
    let first_unpinned = rows
        .iter()
        .position(|row| row.pin.is_none())
        .or(if rows.is_empty() { None } else { Some(0) });
    first_unpinned
        .map(|position| position as u32 + 1)
        .ok_or_else(|| App1Error::NotFound("No item in an empty history".to_string()))
}

fn summary_at(service: &App1Service, number: u32, selected: bool) -> Result<Summary, App1Error> {
    let rows = rows(service);
    let number = if selected {
        selected_number(service)?
    } else {
        number
    };
    let index = resolve_number(number, rows.len())?;
    Ok(rows[index].clone())
}

fn item_view(summary: &Summary, types: Vec<String>, text: Option<String>) -> ItemView {
    ItemView {
        title: summary.title.clone(),
        application: summary.application.clone(),
        first_copied_at: summary.first_copied_at,
        last_copied_at: summary.last_copied_at,
        number_of_copies: u32::try_from(summary.number_of_copies).unwrap_or(u32::MAX),
        pin: summary.pin.clone(),
        types,
        text,
    }
}

/// §4.3's alias table as `write_back_offer` resolves it: the plain-text names and the RTF names
/// name the stored bytes they were stored under. `x-special/gnome-copied-files` is *derived*
/// from `text/uri-list` (not stored under that name), so it is not an alias here.
fn stored_name(requested: &str, stored: &str) -> bool {
    requested == stored
        || (stored == TEXT_PLAIN_STORED && TEXT_PLAIN_WRITE_BACK_NAMES.contains(&requested))
        || (RTF_NAMES.contains(&stored) && RTF_NAMES.contains(&requested))
}

async fn get(service: &App1Service, number: u32, selected: bool) -> Result<ItemView, App1Error> {
    let summary = summary_at(service, number, selected)?;
    let reader = service
        .worker
        .borrow()
        .as_ref()
        .map(|worker| worker.reader().clone())
        .ok_or_else(|| internal("store worker is not running"))?;
    let id = summary.id;
    let item = gio::spawn_blocking(move || reader.load_item_blocking(id, false))
        .await
        .map_err(|_| internal("store read task failed"))?
        .map_err(|error| internal(error.kind()))?
        .ok_or_else(|| App1Error::NotFound(format!("No item {number}")))?;
    let types: Vec<String> = item
        .contents
        .iter()
        .map(|content| content.mime_type.clone())
        .collect();
    let text = if types.iter().any(|name| name == TEXT_PLAIN_STORED) {
        let reader = service
            .worker
            .borrow()
            .as_ref()
            .map(|worker| worker.reader().clone())
            .ok_or_else(|| internal("store worker is not running"))?;
        let id = summary.id;
        let bytes = gio::spawn_blocking(move || read_text_blocking(&reader, id))
            .await
            .map_err(|_| internal("store read task failed"))??;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    } else {
        None
    };
    Ok(item_view(&summary, types, text))
}

/// `Get`'s `text`: the plain content, blob or inline, once (D20 bounds it to one content).
fn read_text_blocking(reader: &StoreReaderHandle, id: i64) -> Result<Vec<u8>, App1Error> {
    reader
        .read_content_blocking(id, TEXT_PLAIN_STORED)
        .map_err(|error| internal(error.kind()))
}

async fn select(service: &App1Service, number: u32, paste: bool) -> Result<String, App1Error> {
    let summary = summary_at(service, number, false)?;
    let reader = service
        .worker
        .borrow()
        .as_ref()
        .map(|worker| worker.reader().clone())
        .ok_or_else(|| internal("store worker is not running"))?;
    let id = summary.id;
    let reader_for_load = reader.clone();
    let item = gio::spawn_blocking(move || reader_for_load.load_item_blocking(id, false))
        .await
        .map_err(|_| internal("store read task failed"))?
        .map_err(|error| internal(error.kind()))?
        .ok_or_else(|| App1Error::NotFound(format!("No item {number}")))?;

    let backend = service.backend.borrow().clone();
    #[cfg(feature = "kde")]
    if let Some(DesktopSide::Kde(side)) = &backend {
        // No size cap: data control streams each type to whoever pastes (TASK-5.3.2).
        if !side.offer_item(&item, reader).await {
            return Err(App1Error::BridgeUnavailable(
                "KDE clipboard unavailable".to_string(),
            ));
        }
        if may_paste(service, paste) {
            let overrides = PopupSettings::from_settings(&service.gsettings).paste_key_overrides;
            let outcome = side
                .paste_into_active(|target| choose_combo(target, &overrides))
                .await;
            info!(?outcome, "select: pasted");
            if deliver_paste(outcome) == PasteDelivery::NotifyFailed {
                notify_paste_failed(service);
            }
        }
        return Ok(summary.title);
    }

    // The single best type that fits the bridge's 1 MiB (spike S2, §5.7's order).
    let best = [TEXT_PLAIN_STORED, "image/png", URI_LIST]
        .into_iter()
        .find_map(|name| {
            item.contents
                .iter()
                .find(|content| {
                    content.mime_type == name
                        && content.size >= 0
                        && content.size <= SELECT_MAX_BYTES
                })
                .map(|content| (content.mime_type.clone(), content.hash))
        })
        .ok_or_else(|| App1Error::TooLarge("Item exceeds 1 MiB".to_string()))?;

    let backend = match backend {
        Some(DesktopSide::Gnome(backend))
            if matches!(*service.bridge_state.borrow(), BridgeState::Ok { .. }) =>
        {
            Some(backend)
        }
        _ => None,
    };
    let backend = backend
        .ok_or_else(|| App1Error::BridgeUnavailable("GNOME bridge unavailable".to_string()))?;

    let (mime_type, hash) = best;
    let bytes = reader
        .read_content_by_hash(hash, &mime_type)
        .await
        .map_err(|error| internal(error.kind()))?;
    if !backend.write_selection(&mime_type, bytes).await {
        return Err(App1Error::BridgeUnavailable(
            "GNOME bridge refused the write".to_string(),
        ));
    }

    // The echo comes back through capture and merges by hash (§5.2): nothing is recorded here.
    if may_paste(service, paste) {
        deliver_selection_paste(service, &backend).await;
    }
    Ok(summary.title)
}

/// ADR-017: without `cli-paste` a paste request copies only; the CLI reads the same key.
fn may_paste(service: &App1Service, asked: bool) -> bool {
    let allowed = service.gsettings.boolean("cli-paste");
    if asked && !allowed {
        info!("select: paste skipped (cli-paste off)");
    }
    asked && allowed
}

async fn deliver_selection_paste(service: &App1Service, backend: &Rc<GnomePopup>) {
    let Some((token, app_id, wm_class)) = backend.focus_target().await else {
        warn!("select --paste: focus target unavailable");
        notify_paste_failed(service);
        return;
    };
    if token == FocusToken(0) {
        notify_paste_failed(service);
        return;
    }
    let overrides = PopupSettings::from_settings(&service.gsettings).paste_key_overrides;
    let is_terminal = backend.target_is_terminal(token).await;
    let target = Target {
        token,
        app_id,
        wm_class,
        is_terminal,
    };
    let combo = choose_combo(&target, &overrides);
    let outcome = backend.paste(&target, combo).await;
    if deliver_paste(outcome) == PasteDelivery::NotifyFailed {
        notify_paste_failed(service);
    }
}

/// Streams one content into the caller's file: the location is resolved off the main context
/// and the copy runs on its own thread (D20: a blob path is copied in chunks; only an inline
/// value — ≤ 256 KiB — is ever in memory).
async fn read_content(
    service: &App1Service,
    number: u32,
    mime_type: String,
    file: File,
    reply: Sender<Result<u64, App1Error>>,
) {
    let Some(slot) = StreamSlot::take() else {
        let _ = reply.send_blocking(Err(App1Error::InvalidArgument(format!(
            "Busy: {MAX_STREAMS} streams are already running"
        ))));
        return;
    };
    let reader = service
        .worker
        .borrow()
        .as_ref()
        .map(|worker| worker.reader().clone());
    let Some(reader) = reader else {
        let _ = reply.send_blocking(Err(internal("store worker is not running")));
        return;
    };
    let rows = rows(service);
    let reader_for_read = reader.clone();
    let requested = mime_type.clone();
    let prepared =
        gio::spawn_blocking(move || prepare_read(rows, &reader_for_read, number, &requested)).await;
    let location = match prepared {
        Ok(location) => location,
        Err(_) => {
            let _ = reply.send_blocking(Err(internal("store read task failed")));
            return;
        }
    };
    let location = match location {
        Ok(location) => location,
        Err(error) => {
            let _ = reply.send_blocking(Err(error));
            return;
        }
    };
    let thread = std::thread::Builder::new()
        .name("coppy-app1-read".to_string())
        .spawn(move || {
            let _slot = slot;
            let _ = reply.send_blocking(stream_location(location, file));
        });
    if let Err(error) = thread {
        warn!("read-content thread failed: {error}");
    }
}

fn prepare_read(
    rows: Vec<Summary>,
    reader: &StoreReaderHandle,
    number: u32,
    requested: &str,
) -> Result<ContentLocation, App1Error> {
    let index = resolve_number(number, rows.len())?;
    let id = rows[index].id;
    let item = reader
        .load_item_blocking(id, false)
        .map_err(|error| internal(error.kind()))?
        .ok_or_else(|| App1Error::NotFound(format!("No item {number}")))?;
    let stored = item
        .contents
        .iter()
        .find(|content| stored_name(requested, &content.mime_type))
        .map(|content| content.mime_type.clone())
        .ok_or_else(|| App1Error::NoSuchType(format!("Item {number} has no type {requested}")))?;
    reader
        .content_location_blocking(id, &stored)
        .map_err(|error| internal(error.kind()))?
        .ok_or_else(|| App1Error::NoSuchType(format!("Item {number} has no type {requested}")))
}

/// Waits until `file` accepts bytes or the earlier of `STALL_DEADLINE` and the whole-stream
/// deadline expires. The caller's open file description keeps its flags (TASK-3.1.2-R2): a
/// third-party caller may have passed its stdout or a pipe it uses after the call.
fn wait_writable(file: &File, deadline: std::time::Instant) -> Result<(), App1Error> {
    use rustix::event::{PollFd, PollFlags, Timespec};
    let now = std::time::Instant::now();
    if now >= deadline {
        warn!("read-content: whole-stream deadline reached; stream closed");
        return Err(internal("write deadline exceeded"));
    }
    let wait = deadline.saturating_duration_since(now).min(STALL_DEADLINE);
    let timeout = Timespec {
        tv_sec: wait.as_secs() as i64,
        tv_nsec: wait.subsec_nanos() as _,
    };
    let mut fds = [PollFd::new(file, PollFlags::OUT)];
    let ready =
        rustix::event::poll(&mut fds, Some(&timeout)).map_err(|_| internal("write failed"))?;
    if ready == 0 {
        if std::time::Instant::now() >= deadline {
            warn!("read-content: whole-stream deadline reached; stream closed");
            return Err(internal("write deadline exceeded"));
        }
        warn!("read-content: the caller stopped reading; stream closed");
        return Err(internal("write stalled"));
    }
    Ok(())
}

/// Polls before every at-most-`PIPE_BUF` write; returns when all bytes are written or either
/// deadline expires (TASK-3.1.2-R2).
fn write_with_deadline(
    file: &mut File,
    mut bytes: &[u8],
    deadline: std::time::Instant,
) -> Result<(), App1Error> {
    while !bytes.is_empty() {
        wait_writable(file, deadline)?;
        let chunk = bytes.len().min(WRITE_CHUNK);
        match file.write(&bytes[..chunk]) {
            Ok(0) => return Err(internal("write failed")),
            Ok(written) => bytes = &bytes[written..],
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return Err(internal("write failed")),
        }
    }
    Ok(())
}

fn stream_location(location: ContentLocation, mut file: File) -> Result<u64, App1Error> {
    let deadline = std::time::Instant::now() + STREAM_DEADLINE;
    match location {
        ContentLocation::Inline(value) => {
            write_with_deadline(&mut file, &value, deadline)?;
            Ok(value.len() as u64)
        }
        ContentLocation::Blob(path) => {
            let mut source = std::fs::File::open(&path).map_err(|_| internal("blob missing"))?;
            let mut chunk = vec![0u8; READ_CHUNK];
            let mut written = 0u64;
            loop {
                let read = std::io::Read::read(&mut source, &mut chunk)
                    .map_err(|_| internal("blob read failed"))?;
                if read == 0 {
                    break;
                }
                write_with_deadline(&mut file, &chunk[..read], deadline)?;
                written += read as u64;
            }
            Ok(written)
        }
    }
}

async fn delete(service: &App1Service, number: u32) -> Result<(), App1Error> {
    let summary = summary_at(service, number, false)?;
    let worker = service
        .worker
        .borrow()
        .clone()
        .ok_or_else(|| internal("store worker is not running"))?;
    let id = summary.id;
    let removed = gio::spawn_blocking(move || worker.delete_blocking(id))
        .await
        .map_err(|_| internal("store write task failed"))?
        .map_err(|error| internal(error.kind()))?;
    if removed {
        Ok(())
    } else {
        Err(App1Error::NotFound(format!("No item {number}")))
    }
}

async fn clear(service: &App1Service, all: bool) -> Result<(), App1Error> {
    let worker = service
        .worker
        .borrow()
        .clone()
        .ok_or_else(|| internal("store worker is not running"))?;
    gio::spawn_blocking(move || {
        if all {
            worker.clear_all_blocking()
        } else {
            worker.clear_blocking()
        }
    })
    .await
    .map_err(|_| internal("store write task failed"))?
    .map_err(|error| internal(error.kind()))?;

    if PopupSettings::from_settings(&service.gsettings).clear_system_clipboard {
        let backend_for_clear = service.backend.borrow().clone();
        if let Some(backend) = backend_for_clear {
            backend.empty_clipboard(&service.bridge_state).await;
        }
    }
    info!(all, "App1 Clear done");
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn stored_names_resolve_the_plain_and_rtf_aliases() {
        for plain in TEXT_PLAIN_WRITE_BACK_NAMES {
            assert!(stored_name(plain, TEXT_PLAIN_STORED), "{plain}");
        }
        assert!(!stored_name("text/html", TEXT_PLAIN_STORED));
        for rtf in RTF_NAMES {
            assert!(stored_name(rtf, RTF_NAMES[0]), "{rtf}");
            assert!(stored_name(rtf, RTF_NAMES[1]), "{rtf}");
        }
        assert!(stored_name(URI_LIST, URI_LIST));
        // Derived, never stored under this name (TASK-3.1.2's comment).
        assert!(!stored_name("x-special/gnome-copied-files", URI_LIST));
    }

    /// TASK-3.1.2-R2: a reader that keeps accepting bytes, but slower than the whole-stream
    /// ceiling, ends the stream at the ceiling instead of holding its slot.
    #[test]
    fn stream_location_ends_a_slow_stream_at_the_whole_stream_ceiling() {
        let (mut reader, writer) = std::io::pipe().unwrap();
        let drain = std::thread::spawn(move || {
            let mut small = [0u8; 2048];
            for _ in 0..40 {
                match std::io::Read::read(&mut reader, &mut small) {
                    Ok(0) | Err(_) => return,
                    Ok(_) => std::thread::sleep(Duration::from_millis(100)),
                }
            }
            let mut rest = Vec::new();
            let _ = std::io::Read::read_to_end(&mut reader, &mut rest);
        });

        let dir = std::env::temp_dir().join("coppy-app1-stream-ceiling-test");
        std::fs::create_dir_all(&dir).unwrap();
        let blob = dir.join("slow.bin");
        std::fs::write(&blob, vec![7u8; 1024 * 1024]).unwrap();
        let file = File::from(std::os::fd::OwnedFd::from(writer));
        let started = std::time::Instant::now();
        assert!(stream_location(ContentLocation::Blob(blob), file).is_err());
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the stream outlived its ceiling: {:?}",
            started.elapsed()
        );
        drain.join().unwrap();
    }

    #[test]
    fn stream_location_copies_inline_bytes_and_blob_chunks() {
        let dir = std::env::temp_dir().join("coppy-app1-stream-test");
        std::fs::create_dir_all(&dir).unwrap();
        let inline_path = dir.join("inline.out");
        let file = File::create(&inline_path).unwrap();
        let written = stream_location(ContentLocation::Inline(b"hello".to_vec()), file).unwrap();
        assert_eq!(written, 5);
        assert_eq!(std::fs::read(&inline_path).unwrap(), b"hello");

        let payload = vec![7u8; READ_CHUNK * 2 + 3];
        let blob = dir.join("blob.bin");
        std::fs::write(&blob, &payload).unwrap();
        let out = dir.join("blob.out");
        let file = File::create(&out).unwrap();
        let written = stream_location(ContentLocation::Blob(blob), file).unwrap();
        assert_eq!(written, payload.len() as u64);
        assert_eq!(std::fs::read(&out).unwrap(), payload);
    }

    #[test]
    fn item_view_keeps_absent_keys_absent() {
        let summary = Summary {
            id: 1,
            title: "Image · 2×2".to_string(),
            pin: None,
            application: None,
            first_copied_at: 1,
            last_copied_at: 2,
            number_of_copies: 1,
            kinds: Default::default(),
            ocr_text: false,
        };
        let view = item_view(&summary, vec!["image/png".to_string()], None);
        assert_eq!(view.pin, None);
        assert_eq!(view.application, None);
        assert_eq!(view.text, None);
        assert_eq!(view.types, vec!["image/png".to_string()]);
    }
}
