//! GNOME capture backend: trusted-sender subscription, pipe reads on `linuxxy-capture`
//! worker thread (TASK-1.3.2; PROJECT-PLAN §5.1, §11.3).

use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use futures_lite::stream::StreamExt;
use linuxxy_core::capture::{CaptureOutcome, MAX_TYPE_BYTES, ReadError, SelectionReader};
use linuxxy_core::rules::{Selection, SelectionEvent, SettingsEffect};
use linuxxy_core::store::{HistorySettings, StoreError};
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
pub(crate) struct Wake {
    pub(crate) read: Arc<OwnedFd>,
    pub(crate) write: Arc<OwnedFd>,
}

impl Wake {
    pub(crate) fn new() -> std::io::Result<Self> {
        let (read, write) = pipe_with(PipeFlags::CLOEXEC | PipeFlags::NONBLOCK)?;
        Ok(Self {
            read: Arc::new(read),
            write: Arc::new(write),
        })
    }

    pub(crate) fn signal(&self) {
        // A full pipe already holds a pending wake-up; nothing is lost by dropping this one.
        let _ = rustix::io::write(&*self.write, &[1]);
    }

    pub(crate) fn clear(&self) {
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

    pub(crate) fn set_wake(&mut self, wake: Wake) {
        self.wake = Some(wake);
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

pub use crate::store_worker::{
    EventSender, StoppedWorker, StoreWorkerHandle as CaptureWorkerHandle,
};

pub type CaptureWorkerReceiver = async_channel::Receiver<(CaptureOutcome, Option<SettingsEffect>)>;

/// Starts the store worker and attaches the GNOME selection reader (TASK-2.3.1).
pub fn start_capture_worker(
    data_dir: PathBuf,
    history_settings: HistorySettings,
    connection: zbus::Connection,
    trusted_unique_name: UniqueName<'static>,
    _previous: Option<StoppedWorker>,
) -> Result<(CaptureWorkerHandle, CaptureWorkerReceiver), StoreError> {
    let (worker, receivers) = crate::store_worker::start_store_worker(data_dir, history_settings)?;
    worker.attach_gnome_reader(connection, trusted_unique_name);
    Ok((worker, receivers.capture_rx))
}
