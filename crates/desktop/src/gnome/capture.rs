//! GNOME capture backend: trusted-sender subscription, pipe reads on `linuxxy-capture`
//! worker thread (TASK-1.3.2; PROJECT-PLAN §5.1, §11.3).

use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use futures_lite::stream::StreamExt;
use linuxxy_core::capture::{
    CaptureOutcome, MAX_TYPE_BYTES, ReadError, SelectionReader, on_selection_changed,
};
use linuxxy_core::clock::SystemClock;
use linuxxy_core::rules::{CaptureSettings, Selection, SelectionEvent, SettingsEffect};
use linuxxy_core::store::{History, HistorySettings, StoreError};
use rustix::event::{PollFd, PollFlags, poll};
use rustix::pipe::{PipeFlags, pipe_with};
use zbus::names::UniqueName;

use super::BRIDGE_OBJECT_PATH;
use crate::boundary;

/// No byte for this long ends a read with "timeout" (spike S4 outcome B; TASK-1.3.2).
pub const READ_STALL: Duration = Duration::from_secs(2);

/// Upper bound on one read however steadily bytes trickle in — a source writing one byte per
/// second must not hold the worker (Phase-1.3 security review, finding 1).
pub const READ_DEADLINE: Duration = Duration::from_secs(30);

#[derive(Debug, PartialEq, Eq)]
pub enum DrainOutcome {
    Success(Vec<u8>),
    OverCap(Vec<u8>),
}

#[derive(Debug, PartialEq, Eq)]
pub enum DrainError {
    Timeout,
    /// The wake fd became readable: a newer event is queued or capture is stopping.
    Aborted,
    Io(String),
}

/// Drains `read_end` up to `cap + 1` bytes. Ends with `Timeout` after `stall` without a byte or
/// at `deadline`, and with `Aborted` as soon as `wake` is readable.
pub fn drain_pipe(
    read_end: OwnedFd,
    cap: usize,
    stall: Duration,
    deadline: Instant,
    wake: Option<BorrowedFd<'_>>,
) -> Result<DrainOutcome, DrainError> {
    let mut bytes = Vec::new();
    let mut buf = [0u8; 64 * 1024];

    loop {
        let now = Instant::now();
        if now >= deadline {
            return Err(DrainError::Timeout);
        }
        let wait = stall.min(deadline - now);
        let ts = rustix::time::Timespec {
            tv_sec: wait.as_secs() as _,
            tv_nsec: wait.subsec_nanos() as _,
        };
        let mut pfds = vec![PollFd::from_borrowed_fd(read_end.as_fd(), PollFlags::IN)];
        if let Some(wake) = wake {
            pfds.push(PollFd::from_borrowed_fd(wake, PollFlags::IN));
        }
        let res = match poll(&mut pfds, Some(&ts)) {
            Ok(n) => n,
            Err(rustix::io::Errno::INTR) => continue,
            Err(e) => return Err(DrainError::Io(e.to_string())),
        };
        if res == 0 {
            return Err(DrainError::Timeout);
        }
        if pfds.len() > 1 && !pfds[1].revents().is_empty() {
            return Err(DrainError::Aborted);
        }
        if pfds[0].revents().is_empty() {
            continue;
        }
        match rustix::io::read(&read_end, &mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let remaining = (cap + 1).saturating_sub(bytes.len());
                let to_take = n.min(remaining);
                let needed = bytes.len() + to_take;
                if bytes.capacity() < needed {
                    let next_cap = (bytes.capacity() * 2).max(needed).min(cap + 1);
                    bytes.reserve_exact(next_cap - bytes.len());
                }
                bytes.extend_from_slice(&buf[..to_take]);
                if bytes.len() > cap {
                    drop(read_end);
                    return Ok(DrainOutcome::OverCap(bytes));
                }
            }
            Err(rustix::io::Errno::INTR) => continue,
            Err(e) => return Err(DrainError::Io(e.to_string())),
        }
    }
    Ok(DrainOutcome::Success(bytes))
}

/// The worker's wake pipe: one byte per queued event or stop request aborts the read in flight.
#[derive(Clone)]
struct Wake {
    read: Arc<OwnedFd>,
    write: Arc<OwnedFd>,
}

impl Wake {
    fn new() -> std::io::Result<Self> {
        let (read, write) = pipe_with(PipeFlags::CLOEXEC | PipeFlags::NONBLOCK)?;
        Ok(Self {
            read: Arc::new(read),
            write: Arc::new(write),
        })
    }

    fn signal(&self) {
        // A full pipe already holds a pending wake-up; nothing is lost by dropping this one.
        let _ = rustix::io::write(&*self.write, &[1]);
    }

    fn clear(&self) {
        let mut buf = [0u8; 64];
        while matches!(rustix::io::read(&*self.read, &mut buf), Ok(n) if n > 0) {}
    }
}

type CallResult = zbus::Result<zbus::Message>;

/// Reads selection representations from `GnomeBridge1` over a pipe (TASK-1.3.2).
pub struct GnomeReader<F = Box<dyn Fn() -> bool + Send>> {
    connection: zbus::Connection,
    trusted_unique_name: UniqueName<'static>,
    queue_check: F,
    wake: Option<Wake>,
}

impl GnomeReader<Box<dyn Fn() -> bool + Send>> {
    pub fn new(connection: zbus::Connection, trusted_unique_name: UniqueName<'static>) -> Self {
        Self {
            connection,
            trusted_unique_name,
            queue_check: Box::new(|| false),
            wake: None,
        }
    }
}

impl<F: Fn() -> bool + Send> GnomeReader<F> {
    pub fn with_queue_check(
        connection: zbus::Connection,
        trusted_unique_name: UniqueName<'static>,
        queue_check: F,
    ) -> Self {
        Self {
            connection,
            trusted_unique_name,
            queue_check,
            wake: None,
        }
    }

    /// Runs `ReadSelection` on its own thread; the result arrives on the returned channel. The
    /// call owns the write end, so the drain sees EOF only after the reply — the trap in
    /// `capture-pipeline.md`.
    fn spawn_call(
        &self,
        serial: u64,
        mime: &str,
        write_end: OwnedFd,
    ) -> Result<mpsc::Receiver<CallResult>, ReadError> {
        let (tx, rx) = mpsc::channel();
        let connection = self.connection.clone();
        let dest = self.trusted_unique_name.clone();
        let mime_owned = mime.to_string();
        std::thread::Builder::new()
            .name("linuxxy-read".to_string())
            .spawn(move || {
                let res = zbus::block_on(async {
                    let body = (
                        serial,
                        mime_owned.as_str(),
                        zbus::zvariant::Fd::from(&write_end),
                    );
                    connection
                        .call_method(
                            Some(dest.as_str()),
                            BRIDGE_OBJECT_PATH,
                            Some("io.github.smlblr.Linuxxy.GnomeBridge1"),
                            "ReadSelection",
                            &body,
                        )
                        .await
                });
                drop(write_end);
                let _ = tx.send(res);
            })
            .map_err(|e| ReadError::Failed(format!("spawn: {e}")))?;
        Ok(rx)
    }
}

fn call_error(result: CallResult) -> Option<ReadError> {
    match result {
        Ok(_) => None,
        Err(zbus::Error::MethodError(name, ..)) => {
            if name.as_str() == "io.github.smlblr.Linuxxy.Error.Stale" {
                Some(ReadError::Stale)
            } else {
                Some(ReadError::Failed(name.as_str().to_string()))
            }
        }
        Err(err) => Some(ReadError::Failed(err.to_string())),
    }
}

impl<F: Fn() -> bool + Send> SelectionReader for GnomeReader<F> {
    fn read(&mut self, serial: u64, mime: &str) -> Result<Vec<u8>, ReadError> {
        if (self.queue_check)() {
            return Err(ReadError::Stale);
        }

        let (read_end, write_end) =
            pipe_with(PipeFlags::CLOEXEC).map_err(|e| ReadError::Failed(format!("pipe: {e}")))?;
        let reply = self.spawn_call(serial, mime, write_end)?;

        let wake = self.wake.as_ref().map(|w| w.read.as_fd());
        let deadline = Instant::now() + READ_DEADLINE;
        let drained = drain_pipe(read_end, MAX_TYPE_BYTES, READ_STALL, deadline, wake);

        // Only a full drain waits for the reply; on every other path the call thread is left to
        // finish on its own, so a source that never answers cannot hold the worker.
        match drained {
            Err(DrainError::Aborted) => Err(ReadError::Stale),
            Err(DrainError::Timeout) => Err(ReadError::Failed("timeout".to_string())),
            Err(DrainError::Io(e)) => Err(ReadError::Failed(e)),
            Ok(DrainOutcome::OverCap(_)) => Err(ReadError::Failed("over cap".to_string())),
            Ok(DrainOutcome::Success(bytes)) => match reply.recv_timeout(READ_STALL) {
                Err(_) => Err(ReadError::Failed("timeout".to_string())),
                Ok(result) => match call_error(result) {
                    Some(err) => Err(err),
                    None if bytes.len() > MAX_TYPE_BYTES => {
                        Err(ReadError::Failed("over cap".to_string()))
                    }
                    None => Ok(bytes),
                },
            },
        }
    }
}

/// Subscribes to `SelectionChanged` filtered strictly to `trusted_unique_name`.
pub async fn subscribe_selection_changed(
    connection: &zbus::Connection,
    trusted_unique_name: &UniqueName<'_>,
) -> zbus::Result<impl futures_lite::Stream<Item = SelectionEvent>> {
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender(trusted_unique_name.as_str())?
        .interface("io.github.smlblr.Linuxxy.GnomeBridge1")?
        .member("SelectionChanged")?
        .path(BRIDGE_OBJECT_PATH)?
        .build();
    let stream = zbus::MessageStream::for_match_rule(rule, connection, None).await?;
    let trusted_str = trusted_unique_name.as_str().to_string();
    Ok(stream.filter_map(move |msg_res| {
        let msg = msg_res.ok()?;
        if msg.header().sender().map(|s| s.as_str()) != Some(trusted_str.as_str()) {
            return None;
        }
        let (serial, sel_str, mime_types, app_id, wm_class, from_linuxxy): (
            u64,
            String,
            Vec<String>,
            String,
            String,
            bool,
        ) = msg.body().deserialize().ok()?;
        // Drop the event whole on any violation — never truncate, never repair (TASK-2.2.3).
        let violations = [
            boundary::check_id("app_id", &app_id),
            boundary::check_id("wm_class", &wm_class),
            boundary::check_mime_types(&mime_types),
        ];
        if let Some(violation) = violations.into_iter().find_map(|result| result.err()) {
            boundary::warn_rejected("SelectionChanged", violation);
            return None;
        }
        // API-CONTRACT: "clipboard" | "primary"; anything else is treated as not-CLIPBOARD.
        let selection = if sel_str.eq_ignore_ascii_case("clipboard") {
            Selection::Clipboard
        } else {
            Selection::Primary
        };
        Some(SelectionEvent {
            serial,
            selection,
            mime_types,
            app_id,
            wm_class,
            from_linuxxy,
        })
    }))
}

/// The worker thread after [`CaptureWorkerHandle::stop`]: pass it to the next
/// [`start_capture_worker`], whose thread joins it before opening the store — never the GTK
/// main thread (Phase-1.3 security review, finding 1).
pub struct StoppedWorker(Option<std::thread::JoinHandle<()>>);

impl StoppedWorker {
    /// Blocks until the old worker has exited. For tests and the worker thread only.
    pub fn join(mut self) {
        if let Some(handle) = self.0.take() {
            let _ = handle.join();
        }
    }
}

/// Sends events to the worker; every send also aborts the read in flight, which the newer
/// owner change makes stale anyway (§5.1 step 4, Phase-1.3 test review finding 6).
#[derive(Clone)]
pub struct EventSender {
    tx: async_channel::Sender<(SelectionEvent, CaptureSettings)>,
    wake: Wake,
    history_settings: Arc<Mutex<Option<HistorySettings>>>,
}

impl EventSender {
    /// The worker applies these before its next capture (§4.4: a lowered `history-size` takes
    /// effect at the next add).
    pub fn set_history_settings(&self, settings: HistorySettings) {
        *self
            .history_settings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(settings);
    }

    #[allow(clippy::result_large_err)]
    pub async fn send(
        &self,
        event: SelectionEvent,
        settings: CaptureSettings,
    ) -> Result<(), async_channel::SendError<(SelectionEvent, CaptureSettings)>> {
        // Wake first: a byte written after the push could abort the very read it announces.
        self.wake.signal();
        self.tx.send((event, settings)).await
    }
}

pub struct CaptureWorkerHandle {
    sender: EventSender,
    join_handle: Option<std::thread::JoinHandle<()>>,
}

impl CaptureWorkerHandle {
    pub fn event_sender(&self) -> EventSender {
        self.sender.clone()
    }

    #[allow(clippy::result_large_err)]
    pub fn send_blocking(
        &self,
        event: SelectionEvent,
        settings: CaptureSettings,
    ) -> Result<(), async_channel::SendError<(SelectionEvent, CaptureSettings)>> {
        self.sender.wake.signal();
        self.sender.tx.send_blocking((event, settings))
    }

    /// Closes the queue and aborts any read in flight without waiting for the thread.
    pub fn stop(mut self) -> StoppedWorker {
        self.sender.tx.close();
        self.sender.wake.signal();
        StoppedWorker(self.join_handle.take())
    }

    /// `stop` and wait. For tests; the GTK main thread uses `stop`.
    pub fn stop_and_join(self) {
        self.stop().join();
    }
}

impl Drop for CaptureWorkerHandle {
    fn drop(&mut self) {
        self.sender.tx.close();
        self.sender.wake.signal();
    }
}

pub type CaptureWorkerReceiver = async_channel::Receiver<(CaptureOutcome, Option<SettingsEffect>)>;

/// Spawns the dedicated `linuxxy-capture` thread owning its own SQLite connection. `previous`
/// is joined on the new thread first, so two workers never open the store at once (the
/// one-sweeping-open rule, `database-schema.md`).
pub fn start_capture_worker(
    data_dir: PathBuf,
    history_settings: HistorySettings,
    connection: zbus::Connection,
    trusted_unique_name: UniqueName<'static>,
    previous: Option<StoppedWorker>,
) -> Result<(CaptureWorkerHandle, CaptureWorkerReceiver), StoreError> {
    let (event_tx, event_rx) = async_channel::unbounded::<(SelectionEvent, CaptureSettings)>();
    let (outcome_tx, outcome_rx) = async_channel::unbounded();
    let wake = Wake::new().map_err(|source| StoreError::Io {
        path: data_dir.clone(),
        source,
    })?;

    let pending = Arc::new(Mutex::new(None));
    let pending_for_check = Arc::clone(&pending);
    let rx_for_check = event_rx.clone();

    let queue_check = move || {
        let mut p = pending_for_check
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if p.is_some() {
            return true;
        }
        match rx_for_check.try_recv() {
            Ok(item) => {
                *p = Some(item);
                true
            }
            Err(_) => false,
        }
    };

    let latest_history = Arc::new(Mutex::new(None::<HistorySettings>));
    let worker_latest = Arc::clone(&latest_history);
    let worker_wake = wake.clone();
    let dir = data_dir.clone();
    let join_handle = std::thread::Builder::new()
        .name("linuxxy-capture".to_string())
        .spawn(move || {
            if let Some(previous) = previous {
                previous.join();
            }
            let clock = SystemClock;
            let mut current = history_settings;
            // A store that cannot open pauses capture visibly and is retried on every copy,
            // instead of the worker exiting silently (M1 milestone review).
            let open =
                |settings: &HistorySettings| match History::open(&dir, clock, settings.clone()) {
                    Ok(h) => {
                        // E9 waits for this line: the store has opened, so start-up recovery has run.
                        tracing::info!("capture worker ready");
                        Ok(h)
                    }
                    Err(e) => {
                        tracing::error!(
                            kind = e.kind(),
                            "capture worker cannot open the history store"
                        );
                        Err(e)
                    }
                };
            let mut history = match open(&current) {
                Ok(h) => Some(h),
                Err(e) => {
                    if outcome_tx
                        .send_blocking((CaptureOutcome::Paused(e), None))
                        .is_err()
                    {
                        return;
                    }
                    None
                }
            };

            let mut reader =
                GnomeReader::with_queue_check(connection, trusted_unique_name, queue_check);
            reader.wake = Some(worker_wake.clone());

            loop {
                let next_item = {
                    let mut p = pending
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    p.take()
                };

                let (event, settings) = match next_item {
                    Some(item) => item,
                    None => match event_rx.recv_blocking() {
                        Ok(item) => item,
                        Err(_) => break,
                    },
                };
                // Wake-ups sent before this point belong to events already taken from the queue;
                // `queue_check` covers any still waiting.
                worker_wake.clear();

                let latest = worker_latest
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take();
                if let Some(latest) = latest {
                    current = latest;
                    if let Some(h) = history.as_mut() {
                        h.set_settings(current.clone());
                    }
                }
                if history.is_none() {
                    match open(&current) {
                        Ok(h) => history = Some(h),
                        Err(e) => {
                            if outcome_tx
                                .send_blocking((CaptureOutcome::Paused(e), None))
                                .is_err()
                            {
                                break;
                            }
                            continue;
                        }
                    }
                }
                let Some(h) = history.as_mut() else { continue };

                let (outcome, effect) =
                    on_selection_changed(&event, &settings, &mut reader, h, &clock);

                if outcome_tx.send_blocking((outcome, effect)).is_err() {
                    break;
                }
            }
        })
        .map_err(|e| StoreError::Io {
            path: data_dir,
            source: e,
        })?;

    Ok((
        CaptureWorkerHandle {
            sender: EventSender {
                tx: event_tx,
                wake,
                history_settings: latest_history,
            },
            join_handle: Some(join_handle),
        },
        outcome_rx,
    ))
}
