//! GNOME capture backend: trusted-sender subscription, pipe reads on `linuxxy-capture`
//! worker thread (TASK-1.3.2; PROJECT-PLAN §5.1, §11.3).

use std::os::fd::AsFd;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_lite::future;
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

/// Read stall timeout: if no bytes arrive from the pipe within this duration, the read fails
/// with timeout (spike S4 outcome B; PROJECT-PLAN §2.5, TASK-1.3.2).
pub const READ_STALL: Duration = Duration::from_secs(2);

#[derive(Debug, PartialEq, Eq)]
pub enum DrainOutcome {
    Success(Vec<u8>),
    OverCap(Vec<u8>),
}

#[derive(Debug, PartialEq, Eq)]
pub enum DrainError {
    Timeout,
    Io(String),
    Panic,
}

/// Concurrently drains `read_end` up to `cap + 1` bytes within `timeout`.
pub fn drain_pipe(
    read_end: rustix::fd::OwnedFd,
    cap: usize,
    timeout: Duration,
) -> Result<DrainOutcome, DrainError> {
    let mut bytes = Vec::new();
    let mut buf = [0u8; 64 * 1024];
    let ts = rustix::time::Timespec {
        tv_sec: timeout.as_secs() as _,
        tv_nsec: timeout.subsec_nanos() as _,
    };

    loop {
        let mut pfd = [PollFd::from_borrowed_fd(read_end.as_fd(), PollFlags::IN)];
        let res = poll(&mut pfd, Some(&ts)).map_err(|e| DrainError::Io(e.to_string()))?;
        if res == 0 {
            return Err(DrainError::Timeout);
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

/// Reads selection representations from `GnomeBridge1` over a pipe (TASK-1.3.2).
pub struct GnomeReader<F = Box<dyn Fn() -> bool + Send>> {
    connection: zbus::Connection,
    trusted_unique_name: UniqueName<'static>,
    queue_check: F,
}

impl GnomeReader<Box<dyn Fn() -> bool + Send>> {
    pub fn new(connection: zbus::Connection, trusted_unique_name: UniqueName<'static>) -> Self {
        Self {
            connection,
            trusted_unique_name,
            queue_check: Box::new(|| false),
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
        }
    }
}

impl<F: Fn() -> bool + Send> SelectionReader for GnomeReader<F> {
    fn read(&mut self, serial: u64, mime: &str) -> Result<Vec<u8>, ReadError> {
        if (self.queue_check)() {
            return Err(ReadError::Stale);
        }

        let (read_end, write_end) =
            pipe_with(PipeFlags::CLOEXEC).map_err(|e| ReadError::Failed(format!("pipe: {e}")))?;

        let drain_handle =
            std::thread::spawn(move || drain_pipe(read_end, MAX_TYPE_BYTES, READ_STALL));

        let connection = self.connection.clone();
        let dest = self.trusted_unique_name.clone();
        let mime_owned = mime.to_string();

        let call_fut = async move {
            let body = (
                serial,
                mime_owned.as_str(),
                zbus::zvariant::Fd::from(&write_end),
            );
            let res = connection
                .call_method(
                    Some(dest.as_str()),
                    BRIDGE_OBJECT_PATH,
                    Some("io.github.smlblr.Linuxxy.GnomeBridge1"),
                    "ReadSelection",
                    &body,
                )
                .await;
            drop(write_end);
            res
        };

        let timed_call = future::or(async { Some(call_fut.await) }, async {
            async_io::Timer::after(READ_STALL).await;
            None
        });

        let dbus_result = zbus::block_on(timed_call);
        let drain_result = drain_handle.join().unwrap_or(Err(DrainError::Panic));

        match dbus_result {
            None => Err(ReadError::Failed("timeout".to_string())),
            Some(Err(err)) => {
                if let zbus::Error::MethodError(name, ..) = &err {
                    if name.as_str() == "io.github.smlblr.Linuxxy.Error.Stale" {
                        return Err(ReadError::Stale);
                    }
                    Err(ReadError::Failed(name.as_str().to_string()))
                } else {
                    Err(ReadError::Failed(err.to_string()))
                }
            }
            Some(Ok(_)) => match drain_result {
                Err(DrainError::Timeout) => Err(ReadError::Failed("timeout".to_string())),
                Err(DrainError::Io(e)) => Err(ReadError::Failed(e)),
                Err(DrainError::Panic) => {
                    Err(ReadError::Failed("drain thread panicked".to_string()))
                }
                Ok(DrainOutcome::OverCap(_)) => Err(ReadError::Failed("over cap".to_string())),
                Ok(DrainOutcome::Success(bytes)) => {
                    if bytes.len() > MAX_TYPE_BYTES {
                        Err(ReadError::Failed("over cap".to_string()))
                    } else {
                        Ok(bytes)
                    }
                }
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
        let selection = match sel_str.as_str() {
            "PRIMARY" => Selection::Primary,
            _ => Selection::Clipboard,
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

pub struct CaptureWorkerHandle {
    event_tx: async_channel::Sender<(SelectionEvent, CaptureSettings)>,
    join_handle: Option<std::thread::JoinHandle<()>>,
}

impl CaptureWorkerHandle {
    pub fn event_sender(&self) -> &async_channel::Sender<(SelectionEvent, CaptureSettings)> {
        &self.event_tx
    }

    #[allow(clippy::result_large_err)]
    pub fn send_blocking(
        &self,
        event: SelectionEvent,
        settings: CaptureSettings,
    ) -> Result<(), async_channel::SendError<(SelectionEvent, CaptureSettings)>> {
        self.event_tx.send_blocking((event, settings))
    }

    pub fn stop(mut self) {
        self.event_tx.close();
        if let Some(handle) = self.join_handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for CaptureWorkerHandle {
    fn drop(&mut self) {
        self.event_tx.close();
        if let Some(handle) = self.join_handle.take() {
            let _ = handle.join();
        }
    }
}

pub type CaptureWorkerReceiver = async_channel::Receiver<(CaptureOutcome, Option<SettingsEffect>)>;

/// Spawns the dedicated `linuxxy-capture` thread owning its own SQLite connection.
pub fn start_capture_worker(
    data_dir: PathBuf,
    history_settings: HistorySettings,
    connection: zbus::Connection,
    trusted_unique_name: UniqueName<'static>,
) -> Result<(CaptureWorkerHandle, CaptureWorkerReceiver), StoreError> {
    let (event_tx, event_rx) = async_channel::unbounded::<(SelectionEvent, CaptureSettings)>();
    let (outcome_tx, outcome_rx) = async_channel::unbounded();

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

    let dir = data_dir.clone();
    let join_handle = std::thread::Builder::new()
        .name("linuxxy-capture".to_string())
        .spawn(move || {
            let clock = SystemClock;
            let mut history = match History::open(&dir, clock, history_settings) {
                Ok(h) => h,
                Err(e) => {
                    tracing::error!("failed to open history store in capture worker: {e:?}");
                    return;
                }
            };

            let mut reader =
                GnomeReader::with_queue_check(connection, trusted_unique_name, queue_check);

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
                        Err(_) => break, // Sender dropped or closed
                    },
                };

                let (outcome, effect) =
                    on_selection_changed(&event, &settings, &mut reader, &mut history, &clock);

                if outcome_tx.send_blocking((outcome, effect)).is_err() {
                    break; // Receiver dropped
                }
            }
        })
        .map_err(|e| StoreError::Io {
            path: data_dir,
            source: e,
        })?;

    Ok((
        CaptureWorkerHandle {
            event_tx,
            join_handle: Some(join_handle),
        },
        outcome_rx,
    ))
}
