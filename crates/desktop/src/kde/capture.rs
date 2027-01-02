//! Clipboard capture on KWin through data control (TASK-5.1.4, PROJECT-PLAN §2.2 row A): `ext` when
//! advertised (Plasma 6.4+), else `zwlr` (6.3). One connection on its own thread feeds §5.1's
//! pipeline with the same `SelectionEvent` and `SelectionReader` contract as GNOME.

use std::collections::HashMap;
use std::hash::Hash;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use coppy_core::capture::{MAX_TYPE_BYTES, ReadError, SelectionReader};
use coppy_core::content::{COPPY_MARKER, SECRET_HINT};
use coppy_core::rules::{Selection, SelectionEvent};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::pipe::{PipeFlags, pipe_with};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, event_created_child};
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1::{self as ext_device, ExtDataControlDeviceV1},
    ext_data_control_manager_v1::ExtDataControlManagerV1,
    ext_data_control_offer_v1::{self as ext_offer, ExtDataControlOfferV1},
    ext_data_control_source_v1::{self as ext_source, ExtDataControlSourceV1},
};
use wayland_protocols_wlr::data_control::v1::client::{
    zwlr_data_control_device_v1::{self as wlr_device, ZwlrDataControlDeviceV1},
    zwlr_data_control_manager_v1::ZwlrDataControlManagerV1,
    zwlr_data_control_offer_v1::{self as wlr_offer, ZwlrDataControlOfferV1},
    zwlr_data_control_source_v1::{self as wlr_source, ZwlrDataControlSourceV1},
};

use super::bridge::{ActiveWindow, SharedActive};
use super::source::{Clipboard, Offered, OwnRequest, serve as serve_paste};
use crate::boundary;
use crate::gnome::capture::{
    DrainError, DrainOutcome, READ_DEADLINE, READ_STALL, Wake, drain_pipe,
};

/// What the Wayland thread does with one read request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Decision<K> {
    Receive(K),
    Stale,
    Secret,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reply {
    Receive,
    Stale,
    Secret,
}

#[derive(Default)]
struct PendingOffer {
    types: Vec<String>,
}

struct Current<K> {
    serial: u64,
    key: K,
    types: Vec<String>,
}

/// The protocol's event order as state: an offer's types arrive before the device's `selection`.
/// Pure, so the rules are tested without a compositor.
pub(crate) struct OfferTracker<K> {
    pending: HashMap<K, PendingOffer>,
    current: Option<Current<K>>,
    serial: u64,
}

impl<K: Hash + Eq + Clone> OfferTracker<K> {
    /// `last_serial` carries the count over a reconnect: a reused serial would let an old read
    /// match a new copy.
    pub(crate) fn new(last_serial: u64) -> Self {
        Self {
            pending: HashMap::new(),
            current: None,
            serial: last_serial,
        }
    }

    pub(crate) fn new_offer(&mut self, key: K) {
        self.pending.insert(key, PendingOffer::default());
    }

    /// One past the limit is kept, so the boundary check sees the excess; past that nothing grows.
    pub(crate) fn offer_type(&mut self, key: &K, mime: String) {
        if let Some(offer) = self.pending.get_mut(key) {
            if offer.types.len() <= boundary::MAX_MIME_TYPES {
                offer.types.push(mime);
            }
        }
    }

    /// The new clipboard selection. Returns the event to forward (none when the boundary check
    /// drops it whole) and the offer that is no longer needed.
    pub(crate) fn selection(&mut self, key: Option<K>) -> (Option<SelectionEvent>, Option<K>) {
        self.serial += 1;
        let previous = self.current.take().map(|c| c.key);
        let Some(key) = key else {
            return (Some(event(self.serial, Vec::new())), previous);
        };
        let types = self
            .pending
            .remove(&key)
            .map(|o| o.types)
            .unwrap_or_default();
        self.current = Some(Current {
            serial: self.serial,
            key,
            types: types.clone(),
        });
        if let Err(violation) = boundary::check_mime_types(&types) {
            boundary::warn_rejected("selection", violation);
            return (None, previous);
        }
        (Some(event(self.serial, types)), previous)
    }

    /// PROJECT-PLAN §5.1: the primary selection is never captured; its offer is destroyed unread.
    pub(crate) fn primary_selection(&mut self, key: Option<K>) -> Option<K> {
        let key = key?;
        self.pending.remove(&key);
        Some(key)
    }

    pub(crate) fn decide(&self, serial: u64) -> Decision<K> {
        match &self.current {
            Some(current) if current.serial == serial => {
                if current.types.iter().any(|t| t == SECRET_HINT) {
                    Decision::Secret
                } else {
                    Decision::Receive(current.key.clone())
                }
            }
            _ => Decision::Stale,
        }
    }
}

fn event(serial: u64, mime_types: Vec<String>) -> SelectionEvent {
    SelectionEvent {
        serial,
        selection: Selection::Clipboard,
        from_coppy: mime_types.iter().any(|t| t == COPPY_MARKER),
        mime_types,
        app_id: String::new(),
        wm_class: String::new(),
    }
}

/// Data control names no source, so a copy belongs to the window KWin last reported active; none
/// reported leaves it unknown (§15 item 15).
fn with_source(event: SelectionEvent, active: &ActiveWindow) -> SelectionEvent {
    SelectionEvent {
        app_id: active.app_id.clone(),
        wm_class: active.resource_class.clone(),
        ..event
    }
}

/// What the other threads ask of the Wayland thread.
pub(crate) enum Request {
    Read(ReadRequest),
    Own(OwnRequest),
}

pub(crate) struct ReadRequest {
    serial: u64,
    mime: String,
    write_end: OwnedFd,
    reply: mpsc::Sender<Reply>,
}

/// Answers one request. The write end is dropped before the reply, so the drain sees EOF as soon
/// as the source closes its copy (the write-end trap in `capture-pipeline.md`).
fn serve<K: Hash + Eq + Clone>(
    tracker: &OfferTracker<K>,
    request: ReadRequest,
    receive: impl FnOnce(&K, &str, BorrowedFd<'_>),
) {
    let decision = tracker.decide(request.serial);
    if let Decision::Receive(key) = &decision {
        if std::env::var_os("COPPY_DEBUG_TIMING").is_some() {
            tracing::debug!(
                "coppy: timing receive serial={} mime={}",
                request.serial,
                request.mime
            );
        }
        receive(key, &request.mime, request.write_end.as_fd());
    }
    drop(request.write_end);
    let _ = request.reply.send(match decision {
        Decision::Receive(_) => Reply::Receive,
        Decision::Stale => Reply::Stale,
        Decision::Secret => Reply::Secret,
    });
}

/// The worker's side: asks the Wayland thread to `receive`, then drains the pipe (§5.1's caps).
pub struct KdeReader {
    requests: mpsc::Sender<Request>,
    thread_wake: Wake,
    queue_check: Box<dyn Fn() -> bool + Send>,
    wake: Option<Wake>,
}

impl KdeReader {
    pub(crate) fn set_queue_check(&mut self, check: Box<dyn Fn() -> bool + Send>) {
        self.queue_check = check;
    }

    pub(crate) fn set_wake(&mut self, wake: Wake) {
        self.wake = Some(wake);
    }
}

impl SelectionReader for KdeReader {
    fn read(&mut self, serial: u64, mime: &str) -> Result<Vec<u8>, ReadError> {
        if (self.queue_check)() {
            return Err(ReadError::Stale);
        }
        let (read_end, write_end) =
            pipe_with(PipeFlags::CLOEXEC).map_err(|e| ReadError::Failed(format!("pipe: {e}")))?;
        let (reply_tx, reply_rx) = mpsc::channel();
        let stopped = || ReadError::Failed("kde capture stopped".to_string());
        self.requests
            .send(Request::Read(ReadRequest {
                serial,
                mime: mime.to_string(),
                write_end,
                reply: reply_tx,
            }))
            .map_err(|_| stopped())?;
        self.thread_wake.signal();
        match reply_rx.recv_timeout(READ_STALL) {
            Ok(Reply::Receive) => {}
            Ok(Reply::Stale) => return Err(ReadError::Stale),
            Ok(Reply::Secret) => return Err(ReadError::Failed("secret".to_string())),
            Err(_) => return Err(stopped()),
        }
        let wake = self.wake.as_ref().map(|w| w.read.as_fd());
        let deadline = Instant::now() + READ_DEADLINE;
        match drain_pipe(read_end, MAX_TYPE_BYTES, READ_STALL, deadline, wake) {
            Err(DrainError::Aborted) => Err(ReadError::Stale),
            Err(DrainError::Timeout) => Err(ReadError::Failed("timeout".to_string())),
            Err(DrainError::Io(e)) => Err(ReadError::Failed(e)),
            Ok(DrainOutcome::OverCap(_)) => Err(ReadError::Failed("over cap".to_string())),
            Ok(DrainOutcome::Success(bytes)) => Ok(bytes),
        }
    }
}

#[derive(Clone)]
enum Offer {
    Ext(ExtDataControlOfferV1),
    Wlr(ZwlrDataControlOfferV1),
}

impl Offer {
    fn receive(&self, mime: &str, fd: BorrowedFd<'_>) {
        match self {
            Offer::Ext(o) => o.receive(mime.to_string(), fd),
            Offer::Wlr(o) => o.receive(mime.to_string(), fd),
        }
    }

    fn destroy(&self) {
        match self {
            Offer::Ext(o) => o.destroy(),
            Offer::Wlr(o) => o.destroy(),
        }
    }
}

type Key = wayland_client::backend::ObjectId;

struct State {
    tracker: OfferTracker<Key>,
    offers: HashMap<Key, Offer>,
    events: async_channel::Sender<SelectionEvent>,
    active: SharedActive,
    /// Set once the selection told on binding is past: nobody knows which app copied it (C-112).
    attached: bool,
    stopped: Option<&'static str>,
}

impl State {
    fn data_offer(&mut self, offer: Offer, id: Key) {
        self.offers.insert(id.clone(), offer);
        self.tracker.new_offer(id);
    }

    fn selection(&mut self, id: Option<Key>) {
        let (event, previous) = self.tracker.selection(id);
        self.forget(previous);
        if !self.attached {
            return;
        }
        if let Some(event) = event {
            // Type names only, never content (§16.5): E5 finds the marked serial by them.
            if std::env::var_os("COPPY_DEBUG_TIMING").is_some() {
                tracing::debug!(
                    "coppy: timing selection serial={} types={:?}",
                    event.serial,
                    event.mime_types
                );
            }
            let active = self.active.get();
            if active.unidentified {
                tracing::info!("kde capture: a copy from an unidentified window is dropped");
                return;
            }
            let event = with_source(event, &active);
            // The newest copy replaces one the app has not taken yet: the older offer is destroyed,
            // so its read could only answer `Stale`.
            if self.events.force_send(event).is_err() {
                self.stopped = Some("the app stopped listening");
            }
        }
    }

    fn primary_selection(&mut self, id: Option<Key>) {
        let gone = self.tracker.primary_selection(id);
        self.forget(gone);
    }

    fn forget(&mut self, id: Option<Key>) {
        if let Some(offer) = id.and_then(|id| self.offers.remove(&id)) {
            offer.destroy();
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for State {
    fn event(
        _: &mut Self,
        _: &wl_seat::WlSeat,
        _: wl_seat::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtDataControlManagerV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &ExtDataControlManagerV1,
        _: <ExtDataControlManagerV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrDataControlManagerV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &ZwlrDataControlManagerV1,
        _: <ZwlrDataControlManagerV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtDataControlDeviceV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ExtDataControlDeviceV1,
        event: ext_device::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_device::Event::DataOffer { id } => {
                state.data_offer(Offer::Ext(id.clone()), id.id())
            }
            ext_device::Event::Selection { id } => state.selection(id.map(|o| o.id())),
            ext_device::Event::PrimarySelection { id } => {
                state.primary_selection(id.map(|o| o.id()))
            }
            ext_device::Event::Finished => {
                state.stopped = Some("the data-control device was finished")
            }
            _ => {}
        }
    }

    event_created_child!(State, ExtDataControlDeviceV1, [
        ext_device::EVT_DATA_OFFER_OPCODE => (ExtDataControlOfferV1, ()),
    ]);
}

impl Dispatch<ZwlrDataControlDeviceV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ZwlrDataControlDeviceV1,
        event: wlr_device::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wlr_device::Event::DataOffer { id } => {
                state.data_offer(Offer::Wlr(id.clone()), id.id())
            }
            wlr_device::Event::Selection { id } => state.selection(id.map(|o| o.id())),
            wlr_device::Event::PrimarySelection { id } => {
                state.primary_selection(id.map(|o| o.id()))
            }
            wlr_device::Event::Finished => {
                state.stopped = Some("the data-control device was finished")
            }
            _ => {}
        }
    }

    event_created_child!(State, ZwlrDataControlDeviceV1, [
        wlr_device::EVT_DATA_OFFER_OPCODE => (ZwlrDataControlOfferV1, ()),
    ]);
}

impl Dispatch<ExtDataControlOfferV1, ()> for State {
    fn event(
        state: &mut Self,
        offer: &ExtDataControlOfferV1,
        event: ext_offer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_offer::Event::Offer { mime_type } = event {
            state.tracker.offer_type(&offer.id(), mime_type);
        }
    }
}

impl Dispatch<ZwlrDataControlOfferV1, ()> for State {
    fn event(
        state: &mut Self,
        offer: &ZwlrDataControlOfferV1,
        event: wlr_offer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wlr_offer::Event::Offer { mime_type } = event {
            state.tracker.offer_type(&offer.id(), mime_type);
        }
    }
}

impl Dispatch<ExtDataControlSourceV1, Arc<Offered>> for State {
    fn event(
        _: &mut Self,
        source: &ExtDataControlSourceV1,
        event: ext_source::Event,
        offered: &Arc<Offered>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_source::Event::Send { mime_type, fd } => serve_paste(offered, mime_type, fd),
            ext_source::Event::Cancelled => source.destroy(),
            _ => {}
        }
    }
}

impl Dispatch<ZwlrDataControlSourceV1, Arc<Offered>> for State {
    fn event(
        _: &mut Self,
        source: &ZwlrDataControlSourceV1,
        event: wlr_source::Event,
        offered: &Arc<Offered>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wlr_source::Event::Send { mime_type, fd } => serve_paste(offered, mime_type, fd),
            wlr_source::Event::Cancelled => source.destroy(),
            _ => {}
        }
    }
}

/// Whether copies reach the app (§15 item 26).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureStatus {
    /// The bound global, for the log: `ext_data_control_manager_v1` or `zwlr_data_control_manager_v1`.
    Attached {
        global: &'static str,
    },
    Lost {
        why: String,
    },
}

/// A capture thread that connects, and reconnects, by itself: its events and its state for the
/// app, and the reader the store worker attaches once.
pub struct KdeCapture {
    /// Holds the newest event only.
    pub events: async_channel::Receiver<SelectionEvent>,
    pub status: async_channel::Receiver<CaptureStatus>,
    requests: mpsc::Sender<Request>,
    thread_wake: Wake,
}

impl KdeCapture {
    pub fn clipboard(&self) -> Clipboard {
        Clipboard::new(self.requests.clone(), self.thread_wake.clone())
    }

    pub fn reader(&self) -> KdeReader {
        KdeReader {
            requests: self.requests.clone(),
            thread_wake: self.thread_wake.clone(),
            queue_check: Box::new(|| false),
            wake: None,
        }
    }
}

/// Starts the capture thread and returns at once: connecting does roundtrips, and a stalled
/// compositor must not hold the caller's main loop. `Err` is a failure of this process only.
pub fn start(active: SharedActive) -> Result<KdeCapture, String> {
    let thread_wake = Wake::new().map_err(|e| format!("wake pipe: {e}"))?;
    let (events_tx, events_rx) = async_channel::bounded(1);
    let (status_tx, status_rx) = async_channel::unbounded();
    let (requests_tx, requests_rx) = mpsc::channel();
    let wake = thread_wake.clone();
    std::thread::Builder::new()
        .name("coppy-kde-capture".to_string())
        .spawn(move || supervise(&events_tx, &status_tx, &requests_rx, &wake, &active))
        .map_err(|e| format!("spawn: {e}"))?;
    Ok(KdeCapture {
        events: events_rx,
        status: status_rx,
        requests: requests_tx,
        thread_wake,
    })
}

/// 1, 2, 4, then every 8 s.
pub(super) fn retry_delay(failures: u32) -> Duration {
    Duration::from_secs(1 << failures.min(3))
}

fn supervise(
    events: &async_channel::Sender<SelectionEvent>,
    status: &async_channel::Sender<CaptureStatus>,
    requests: &mpsc::Receiver<Request>,
    wake: &Wake,
    active: &SharedActive,
) {
    let mut serial = 0;
    let mut failures = 0;
    while !events.is_closed() {
        let why = match connect(events.clone(), active.clone(), serial) {
            Ok(mut session) => {
                failures = 0;
                let _ = status.try_send(CaptureStatus::Attached {
                    global: session.control.global(),
                });
                let ended = run(&mut session, requests, wake);
                serial = session.state.tracker.serial;
                ended
            }
            Err(why) => why,
        };
        if events.is_closed() {
            return;
        }
        // One report per loss; the retries after it stay quiet.
        if failures == 0 {
            let _ = status.try_send(CaptureStatus::Lost { why });
        }
        refuse_requests_for(retry_delay(failures), requests, wake);
        failures = failures.saturating_add(1);
    }
}

/// Waits out the retry delay. There is no offer to read meanwhile, so a request is answered
/// `Stale` at once instead of running into the reader's stall limit.
fn refuse_requests_for(delay: Duration, requests: &mpsc::Receiver<Request>, wake: &Wake) {
    let nothing = OfferTracker::<Key>::new(0);
    let until = Instant::now() + delay;
    loop {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return;
        }
        let timeout = Timespec {
            tv_sec: left.as_secs() as i64,
            tv_nsec: i64::from(left.subsec_nanos()),
        };
        let mut fds = [PollFd::new(&*wake.read, PollFlags::IN)];
        match poll(&mut fds, Some(&timeout)) {
            Ok(0) => return,
            Ok(_) => wake.clear(),
            Err(rustix::io::Errno::INTR) => {}
            Err(_) => std::thread::sleep(left),
        }
        while let Ok(request) = requests.try_recv() {
            match request {
                Request::Read(read) => serve(&nothing, read, |_, _, _| {}),
                Request::Own(own) => drop(own.reply.try_send(false)),
            }
        }
    }
}

/// One Wayland connection with a bound data-control device.
struct WaylandSession {
    conn: Connection,
    queue: EventQueue<State>,
    state: State,
    control: Control,
}

/// The bound protocol, `ext` or its `wlr` original.
enum Control {
    Ext(ExtDataControlManagerV1, ExtDataControlDeviceV1),
    Wlr(ZwlrDataControlManagerV1, ZwlrDataControlDeviceV1),
}

impl Control {
    fn global(&self) -> &'static str {
        match self {
            Self::Ext(..) => "ext_data_control_manager_v1",
            Self::Wlr(..) => "zwlr_data_control_manager_v1",
        }
    }

    /// The source lives until KWin cancels it.
    fn own(&self, offered: &Arc<Offered>, qh: &QueueHandle<State>) {
        match self {
            Self::Ext(manager, device) => {
                let source = manager.create_data_source(qh, offered.clone());
                for name in offered.types() {
                    source.offer(name.to_string());
                }
                device.set_selection(Some(&source));
            }
            Self::Wlr(manager, device) => {
                let source = manager.create_data_source(qh, offered.clone());
                for name in offered.types() {
                    source.offer(name.to_string());
                }
                device.set_selection(Some(&source));
            }
        }
    }
}

/// `Err` names why capture is off: no Wayland connection, or no data-control global.
fn connect(
    events: async_channel::Sender<SelectionEvent>,
    active: SharedActive,
    last_serial: u64,
) -> Result<WaylandSession, String> {
    #[cfg(debug_assertions)]
    if std::env::var_os("COPPY_TEST_NO_DATA_CONTROL").is_some() {
        return Err("no data-control global (test)".to_string());
    }
    let conn = Connection::connect_to_env().map_err(|e| format!("wayland connect: {e}"))?;
    let (globals, mut queue) =
        registry_queue_init::<State>(&conn).map_err(|e| format!("wayland registry: {e}"))?;
    let qh = queue.handle();
    let seat: wl_seat::WlSeat = globals
        .bind(&qh, 1..=1, ())
        .map_err(|e| format!("wl_seat: {e}"))?;
    let control = if let Ok(manager) = globals.bind::<ExtDataControlManagerV1, _, _>(&qh, 1..=1, ())
    {
        let device = manager.get_data_device(&seat, &qh, ());
        Control::Ext(manager, device)
    } else if let Ok(manager) = globals.bind::<ZwlrDataControlManagerV1, _, _>(&qh, 1..=2, ()) {
        let device = manager.get_data_device(&seat, &qh, ());
        Control::Wlr(manager, device)
    } else {
        return Err("no data-control global".to_string());
    };
    let mut state = State {
        tracker: OfferTracker::new(last_serial),
        offers: HashMap::new(),
        events,
        active,
        attached: false,
        stopped: None,
    };
    queue
        .roundtrip(&mut state)
        .map_err(|e| format!("wayland roundtrip: {e}"))?;
    state.attached = true;
    Ok(WaylandSession {
        conn,
        queue,
        state,
        control,
    })
}

/// Blocks in `poll` on the display and the wake pipe: no timers, so an idle session costs nothing.
/// Returns why the session ended.
fn run(session: &mut WaylandSession, requests: &mpsc::Receiver<Request>, wake: &Wake) -> String {
    let WaylandSession {
        conn,
        queue,
        state,
        control,
    } = session;
    loop {
        if let Err(e) = queue.dispatch_pending(state) {
            return e.to_string();
        }
        if let Some(why) = state.stopped {
            return why.to_string();
        }
        if let Err(e) = queue.flush() {
            return e.to_string();
        }
        let Some(guard) = queue.prepare_read() else {
            continue;
        };
        let (display_ready, wake_ready) = {
            let display_fd = guard.connection_fd();
            let mut fds = [
                PollFd::new(&display_fd, PollFlags::IN),
                PollFd::new(&*wake.read, PollFlags::IN),
            ];
            match poll(&mut fds, None) {
                Ok(_) => {}
                Err(rustix::io::Errno::INTR) => continue,
                Err(e) => return e.to_string(),
            }
            (!fds[0].revents().is_empty(), !fds[1].revents().is_empty())
        };
        if display_ready {
            if let Err(e) = guard.read() {
                return e.to_string();
            }
        } else {
            drop(guard);
        }
        if wake_ready {
            wake.clear();
            while let Ok(request) = requests.try_recv() {
                match request {
                    Request::Read(read) => serve(&state.tracker, read, |key, mime, fd| {
                        if let Some(offer) = state.offers.get(key) {
                            offer.receive(mime, fd);
                        }
                        let _ = conn.flush();
                    }),
                    // The roundtrip: once answered, every client sees the new clipboard.
                    Request::Own(own) => {
                        control.own(&own.offered, &queue.handle());
                        let owned = queue.roundtrip(state);
                        let _ = own.reply.try_send(owned.is_ok());
                        if let Err(e) = owned {
                            return e.to_string();
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    fn offered(
        tracker: &mut OfferTracker<u32>,
        key: u32,
        types: &[&str],
    ) -> Option<SelectionEvent> {
        tracker.new_offer(key);
        for t in types {
            tracker.offer_type(&key, (*t).to_string());
        }
        tracker.selection(Some(key)).0
    }

    #[test]
    fn types_arrive_in_order_before_the_selection() {
        let mut tracker = OfferTracker::new(0);
        let event = offered(&mut tracker, 1, &["text/plain", "text/html", "image/png"]).unwrap();
        assert_eq!(event.mime_types, ["text/plain", "text/html", "image/png"]);
        assert_eq!(event.serial, 1);
        assert_eq!(event.selection, Selection::Clipboard);
        assert_eq!(event.app_id, "");
        assert!(!event.from_coppy);
    }

    #[test]
    fn the_previous_selection_offer_is_released() {
        let mut tracker = OfferTracker::new(0);
        offered(&mut tracker, 1, &["text/plain"]);
        tracker.new_offer(2);
        let (_, previous) = tracker.selection(Some(2));
        assert_eq!(previous, Some(1));
        let (event, previous) = tracker.selection(None);
        assert_eq!(previous, Some(2));
        assert!(
            event.unwrap().mime_types.is_empty(),
            "a cleared clipboard is the empty offer"
        );
    }

    #[test]
    fn an_offer_over_the_type_limit_or_with_a_bad_name_is_dropped_whole() {
        let mut tracker = OfferTracker::new(0);
        let many: Vec<String> = (0..33).map(|i| format!("type/n{i}")).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        assert!(offered(&mut tracker, 1, &many).is_none());
        assert!(offered(&mut tracker, 2, &["text/plain", "bad\u{7}name"]).is_none());
        assert!(offered(&mut tracker, 3, &["text/plain"]).is_some());
    }

    #[test]
    fn a_hostile_source_cannot_grow_an_offer_without_bound() {
        let mut tracker = OfferTracker::new(0);
        tracker.new_offer(1u32);
        for i in 0..10_000 {
            tracker.offer_type(&1, format!("type/n{i}"));
        }
        assert_eq!(
            tracker.pending[&1].types.len(),
            boundary::MAX_MIME_TYPES + 1
        );
    }

    #[test]
    fn from_coppy_follows_the_marker_type() {
        let mut tracker = OfferTracker::new(0);
        let event = offered(&mut tracker, 1, &["text/plain", COPPY_MARKER]).unwrap();
        assert!(event.from_coppy);
    }

    #[test]
    fn the_primary_selection_forwards_nothing() {
        let mut tracker = OfferTracker::new(0);
        tracker.new_offer(7u32);
        tracker.offer_type(&7, "text/plain".to_string());
        assert_eq!(tracker.primary_selection(Some(7)), Some(7));
        assert_eq!(tracker.decide(1), Decision::Stale);
        assert_eq!(tracker.serial, 0, "no clipboard event was made");
    }

    fn request(serial: u64) -> (ReadRequest, OwnedFd, mpsc::Receiver<Reply>) {
        let (read_end, write_end) = pipe_with(PipeFlags::CLOEXEC).unwrap();
        let (tx, rx) = mpsc::channel();
        let request = ReadRequest {
            serial,
            mime: "text/plain".to_string(),
            write_end,
            reply: tx,
        };
        (request, read_end, rx)
    }

    #[test]
    fn a_hinted_offer_never_reaches_receive() {
        let mut tracker = OfferTracker::new(0);
        let event = offered(&mut tracker, 1, &["text/plain", SECRET_HINT]).unwrap();
        let (request, _read_end, reply) = request(event.serial);
        let mut received = false;
        serve(&tracker, request, |_, _, _| received = true);
        assert!(!received);
        assert_eq!(reply.recv().unwrap(), Reply::Secret);
    }

    #[test]
    fn a_stale_serial_answers_stale_without_receive() {
        let mut tracker = OfferTracker::new(0);
        let first = offered(&mut tracker, 1, &["text/plain"]).unwrap();
        offered(&mut tracker, 2, &["text/plain"]).unwrap();
        let (request, _read_end, reply) = request(first.serial);
        let mut received = false;
        serve(&tracker, request, |_, _, _| received = true);
        assert!(!received);
        assert_eq!(reply.recv().unwrap(), Reply::Stale);
    }

    #[test]
    fn the_write_end_is_closed_after_receive() {
        let mut tracker = OfferTracker::new(0);
        let event = offered(&mut tracker, 1, &["text/plain"]).unwrap();
        let (request, read_end, reply) = request(event.serial);
        // The drain starts when the reply arrives, as the reader does, while `serve` may still run.
        let drain = std::thread::spawn(move || {
            assert_eq!(reply.recv().unwrap(), Reply::Receive);
            let deadline = Instant::now() + READ_DEADLINE;
            drain_pipe(read_end, MAX_TYPE_BYTES, READ_STALL, deadline, None)
        });
        serve(&tracker, request, |key, mime, fd| {
            assert_eq!((*key, mime), (1, "text/plain"));
            rustix::io::write(fd, b"hello").unwrap();
        });
        let drained = drain.join().unwrap();
        assert_eq!(drained, Ok(DrainOutcome::Success(b"hello".to_vec())));
    }

    #[test]
    fn the_serial_goes_on_after_a_reconnect() {
        let mut first = OfferTracker::new(0);
        offered(&mut first, 1, &["text/plain"]);
        let old = offered(&mut first, 2, &["text/plain"]).unwrap().serial;
        let mut second = OfferTracker::new(first.serial);
        assert_eq!(second.decide(old), Decision::Stale);
        let new = offered(&mut second, 1, &["text/plain"]).unwrap().serial;
        assert!(new > old, "{new} must not repeat a serial up to {old}");
    }

    #[test]
    fn only_the_newest_event_waits_for_the_app() {
        let (events, rx) = async_channel::bounded(1);
        for serial in 1..=3 {
            events.force_send(event(serial, Vec::new())).unwrap();
        }
        assert_eq!(rx.try_recv().unwrap().serial, 3);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn a_copy_belongs_to_the_window_last_reported_active() {
        let active = ActiveWindow {
            id: "{1}".to_string(),
            app_id: "org.kde.konsole".to_string(),
            resource_class: "konsole".to_string(),
            unidentified: false,
        };
        let copy = with_source(event(1, vec!["text/plain".to_string()]), &active);
        assert_eq!(
            (copy.app_id.as_str(), copy.wm_class.as_str()),
            ("org.kde.konsole", "konsole")
        );
        let unknown = with_source(event(2, Vec::new()), &ActiveWindow::default());
        assert_eq!(unknown.app_id, "");
    }

    #[test]
    fn a_read_while_reconnecting_is_stale_at_once() {
        let (tx, rx) = mpsc::channel();
        let wake = Wake::new().unwrap();
        let (request, _read_end, reply) = request(4);
        tx.send(Request::Read(request)).unwrap();
        wake.signal();
        let clipboard = Clipboard::new(tx, wake.clone());
        let started = Instant::now();
        let waiter = std::thread::spawn(move || {
            refuse_requests_for(Duration::from_millis(400), &rx, &wake);
        });
        assert_eq!(reply.recv().unwrap(), Reply::Stale);
        let owned = futures_lite::future::block_on(clipboard.offer(Offered::nothing()));
        assert!(!owned, "nothing to own while reconnecting");
        assert!(started.elapsed() < Duration::from_millis(300));
        waiter.join().unwrap();
        assert!(started.elapsed() >= Duration::from_millis(400));
    }

    #[test]
    fn the_retry_delay_stops_growing_at_eight_seconds() {
        let delays: Vec<u64> = (0..6).map(|n| retry_delay(n).as_secs()).collect();
        assert_eq!(delays, [1, 2, 4, 8, 8, 8]);
    }

    /// The reader against a thread that serves like the Wayland one: stale and secret never read.
    #[test]
    fn the_reader_maps_each_decision() {
        let mut tracker = OfferTracker::new(0);
        offered(&mut tracker, 1, &["text/plain"]);
        offered(&mut tracker, 2, &["text/plain", SECRET_HINT]);
        offered(&mut tracker, 3, &["text/plain"]);
        let (tx, rx) = mpsc::channel::<Request>();
        let wake = Wake::new().unwrap();
        let received = Arc::new(AtomicBool::new(false));
        let seen = received.clone();
        let server = std::thread::spawn(move || {
            for request in rx {
                let Request::Read(request) = request else {
                    continue;
                };
                serve(&tracker, request, |_, _, fd| {
                    seen.store(true, Ordering::SeqCst);
                    rustix::io::write(fd, b"third").unwrap();
                });
            }
        });
        let mut reader = KdeReader {
            requests: tx,
            thread_wake: wake,
            queue_check: Box::new(|| false),
            wake: None,
        };
        assert_eq!(reader.read(1, "text/plain"), Err(ReadError::Stale));
        assert!(!received.load(Ordering::SeqCst));
        assert_eq!(
            reader.read(3, "text/plain"),
            Ok(b"third".to_vec()),
            "the current selection is read"
        );
        drop(reader);
        server.join().unwrap();
    }

    /// A reader served like the Wayland thread; `write` gets its own copy of the write end, as
    /// the source does, so a large write cannot block the reply.
    fn reader_with(
        tracker: OfferTracker<u32>,
        write: fn(OwnedFd),
    ) -> (KdeReader, Arc<AtomicBool>, std::thread::JoinHandle<()>) {
        let (tx, rx) = mpsc::channel::<Request>();
        let received = Arc::new(AtomicBool::new(false));
        let seen = received.clone();
        let server = std::thread::spawn(move || {
            for request in rx {
                let Request::Read(request) = request else {
                    continue;
                };
                serve(&tracker, request, |_, _, fd| {
                    seen.store(true, Ordering::SeqCst);
                    let fd = fd.try_clone_to_owned().unwrap();
                    std::thread::spawn(move || write(fd));
                });
            }
        });
        let reader = KdeReader {
            requests: tx,
            thread_wake: Wake::new().unwrap(),
            queue_check: Box::new(|| false),
            wake: None,
        };
        (reader, received, server)
    }

    #[test]
    fn a_current_hinted_offer_fails_as_secret_without_receive() {
        let mut tracker = OfferTracker::new(0);
        offered(&mut tracker, 1, &["text/plain", SECRET_HINT]);
        let (mut reader, received, server) = reader_with(tracker, |_| {});
        assert_eq!(
            reader.read(1, "text/plain"),
            Err(ReadError::Failed("secret".to_string()))
        );
        assert!(!received.load(Ordering::SeqCst));
        drop(reader);
        server.join().unwrap();
    }

    #[test]
    fn a_newer_queued_copy_answers_stale_before_any_request() {
        let (tx, rx) = mpsc::channel::<Request>();
        let mut reader = KdeReader {
            requests: tx,
            thread_wake: Wake::new().unwrap(),
            queue_check: Box::new(|| true),
            wake: None,
        };
        assert_eq!(reader.read(1, "text/plain"), Err(ReadError::Stale));
        assert!(rx.try_recv().is_err(), "no request reached the thread");
    }

    #[test]
    fn a_stopped_capture_thread_fails_the_read() {
        let (tx, rx) = mpsc::channel::<Request>();
        drop(rx);
        let mut reader = KdeReader {
            requests: tx,
            thread_wake: Wake::new().unwrap(),
            queue_check: Box::new(|| false),
            wake: None,
        };
        assert_eq!(
            reader.read(1, "text/plain"),
            Err(ReadError::Failed("kde capture stopped".to_string()))
        );
    }

    #[test]
    fn a_type_over_the_cap_fails_as_over_cap() {
        let mut tracker = OfferTracker::new(0);
        offered(&mut tracker, 1, &["image/png"]);
        let (mut reader, received, server) = reader_with(tracker, |fd| {
            let chunk = vec![0u8; 64 * 1024];
            let mut left = MAX_TYPE_BYTES + 1;
            while left > 0 {
                let n = left.min(chunk.len());
                match rustix::io::write(&fd, &chunk[..n]) {
                    Ok(written) => left -= written,
                    Err(_) => return,
                }
            }
        });
        assert_eq!(
            reader.read(1, "image/png"),
            Err(ReadError::Failed("over cap".to_string()))
        );
        assert!(received.load(Ordering::SeqCst));
        drop(reader);
        server.join().unwrap();
    }
}
