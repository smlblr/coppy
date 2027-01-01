//! The single store writer and reader model (TASK-2.3.1; MILESTONE-2-PLAN §4).
//!
//! All store writes (captures, pins, deletes, edits, clears) run sequentially on one thread
//! (`coppy-store`) owning the sole write connection. Read operations on demand (preview body,
//! write-back bytes, thumbnails) run on a separate read-only, non-sweeping thread (`coppy-store-read`).

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use async_channel::{Receiver, Sender};
use coppy_core::capture::{CaptureOutcome, ReadError, SelectionReader, on_selection_changed};
use coppy_core::clock::SystemClock;
use coppy_core::order::random_pick;
use coppy_core::rules::{CaptureSettings, SelectionEvent, SettingsEffect};
use coppy_core::store::{
    Checkpoint, ClearOutcome, Edit, EditOutcome, History, HistorySettings, PinOutcome, Store,
    StoreError, StoredItem, Summary,
};
use zbus::names::UniqueName;

use crate::gnome::capture::{GnomeReader, Wake};

/// An immutable summary snapshot published after each store change affecting list order.
#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub generation: u64,
    pub rows: Vec<Summary>,
}

/// Commands executed by the store worker.
#[derive(Debug)]
pub enum StoreCommand {
    Pin(i64),
    Unpin(i64),
    /// Moves the pin at display index `from` to `to` (§5.5 "rewrite on drag", TASK-2.3.2-R8).
    MovePin {
        from: usize,
        to: usize,
    },
    Delete(i64),
    Edit {
        id: i64,
        edit: Edit,
        show_special_symbols: bool,
        image_label: String,
    },
    Clear,
    ClearAll,
    /// §5.3 rule 6: every non-alias, non-image title rebuilt for a changed symbol setting
    /// (TASK-3.2.1).
    RegenerateTitles {
        show_special_symbols: bool,
    },
    /// The banner's *Delete* for a set-aside corrupt store (TASK-3.2.3, C-010).
    DeleteSetAside,
    /// §5.3-A: a recognised title (or `None` for "nothing recognised") (TASK-3.1.4).
    SetOcrTitle {
        id: i64,
        text: Option<String>,
    },
}

/// Outcome of a [`StoreCommand`].
#[derive(Debug)]
pub enum CommandOutcome {
    Pin(PinOutcome),
    Unpin(bool),
    MovePin(bool),
    Delete(bool),
    Edit(EditOutcome),
    Clear(ClearOutcome),
    ClearAll(ClearOutcome),
    RegenerateTitles(usize),
    DeleteSetAside(usize),
    SetOcrTitle(bool),
}

/// Re-exported for the app-side handler (TASK-3.1.2).
pub use coppy_core::store::ContentLocation;

/// True once the WAL is truncated into the database; a reader's snapshot answers `Busy`, which
/// the caller retries at the next command or reader-finished notice.
fn try_checkpoint(history: &History) -> bool {
    match history.checkpoint() {
        Ok(Checkpoint::Done) => true,
        Ok(Checkpoint::Busy) => false,
        Err(e) => {
            tracing::warn!(kind = e.kind(), "checkpoint failed");
            false
        }
    }
}

/// Executes a store command directly on the writer thread (TASK-2.3.1).
pub fn execute_command(
    history: &mut History,
    command: StoreCommand,
    _alphabet: &[char],
) -> Result<CommandOutcome, StoreError> {
    debug_assert_eq!(
        std::thread::current().name(),
        Some("coppy-store"),
        "Store commands must only execute on the coppy-store thread"
    );

    match command {
        StoreCommand::Pin(id) => {
            let outcome = history.pin(id, &mut random_pick())?;
            Ok(CommandOutcome::Pin(outcome))
        }
        StoreCommand::Unpin(id) => {
            let changed = history.unpin(id)?;
            Ok(CommandOutcome::Unpin(changed))
        }
        StoreCommand::MovePin { from, to } => {
            let changed = history.move_pin(from, to)?;
            Ok(CommandOutcome::MovePin(changed))
        }
        StoreCommand::Delete(id) => {
            let changed = history.delete(id)?;
            Ok(CommandOutcome::Delete(changed))
        }
        StoreCommand::SetOcrTitle { id, text } => {
            let changed = history.set_ocr_title(id, text)?;
            Ok(CommandOutcome::SetOcrTitle(changed))
        }
        StoreCommand::Edit {
            id,
            edit,
            show_special_symbols,
            image_label,
        } => {
            let outcome = history.edit(id, edit, show_special_symbols, &image_label)?;
            Ok(CommandOutcome::Edit(outcome))
        }
        StoreCommand::Clear => {
            let outcome = history.clear()?;
            Ok(CommandOutcome::Clear(outcome))
        }
        StoreCommand::ClearAll => {
            let outcome = history.clear_all()?;
            Ok(CommandOutcome::ClearAll(outcome))
        }
        StoreCommand::RegenerateTitles {
            show_special_symbols,
        } => Ok(CommandOutcome::RegenerateTitles(
            history.regenerate_titles(show_special_symbols)?,
        )),
        StoreCommand::DeleteSetAside => {
            Ok(CommandOutcome::DeleteSetAside(history.delete_set_aside()?))
        }
    }
}

pub type ReaderFactory =
    Box<dyn FnOnce(Arc<dyn Fn() -> bool + Send + Sync>) -> Box<dyn SelectionReader + Send> + Send>;

pub(crate) enum WorkerRequest {
    Capture {
        event: SelectionEvent,
        settings: CaptureSettings,
    },
    Command {
        command: StoreCommand,
        reply: Sender<Result<CommandOutcome, StoreError>>,
    },
    SetHistorySettings(HistorySettings),
    SetPinAlphabet(Vec<char>),
    AttachReader(ReaderFactory),
    AttachGnomeReader {
        connection: zbus::Connection,
        trusted_unique_name: UniqueName<'static>,
    },
    #[cfg(feature = "kde")]
    AttachKdeReader(crate::kde::capture::KdeReader),
    DetachReader,
    NotifyReaderFinished,
}

/// Sends capture events to the store worker thread.
#[derive(Clone)]
pub struct EventSender {
    tx: Sender<WorkerRequest>,
    wake: Wake,
    history_settings: Arc<Mutex<Option<HistorySettings>>>,
}

impl EventSender {
    pub fn set_history_settings(&self, settings: HistorySettings) {
        let mut guard = self
            .history_settings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.as_ref() == Some(&settings) {
            return;
        }
        *guard = Some(settings.clone());
        let _ = self
            .tx
            .send_blocking(WorkerRequest::SetHistorySettings(settings));
    }

    #[allow(clippy::result_large_err)]
    pub async fn send(
        &self,
        event: SelectionEvent,
        settings: CaptureSettings,
    ) -> Result<(), async_channel::SendError<(SelectionEvent, CaptureSettings)>> {
        self.wake.signal();
        self.tx
            .send(WorkerRequest::Capture { event, settings })
            .await
            .map_err(|e| match e.into_inner() {
                WorkerRequest::Capture { event, settings } => {
                    async_channel::SendError((event, settings))
                }
                _ => unreachable!(),
            })
    }

    #[allow(clippy::result_large_err)]
    pub fn send_blocking(
        &self,
        event: SelectionEvent,
        settings: CaptureSettings,
    ) -> Result<(), async_channel::SendError<(SelectionEvent, CaptureSettings)>> {
        self.wake.signal();
        self.tx
            .send_blocking(WorkerRequest::Capture { event, settings })
            .map_err(|e| match e.into_inner() {
                WorkerRequest::Capture { event, settings } => {
                    async_channel::SendError((event, settings))
                }
                _ => unreachable!(),
            })
    }
}

/// §5.3-A's queue rows: the item id and its PNG content hash (TASK-3.1.4).
pub type OcrQueue = Vec<(i64, [u8; 32])>;

/// Request sent to the reader thread.
pub enum ReaderRequest {
    LoadItem {
        id: i64,
        with_values: bool,
        reply: Sender<Result<Option<StoredItem>, StoreError>>,
    },
    ReadContent {
        id: i64,
        mime_type: String,
        reply: Sender<Result<Vec<u8>, StoreError>>,
    },
    ReadContentByHash {
        hash: [u8; 32],
        mime_type: String,
        reply: Sender<Result<Vec<u8>, StoreError>>,
    },
    /// §5.3-A's queue: waiting, non-aliased image items with their PNG hash (TASK-3.1.4).
    OcrQueue {
        limit: usize,
        reply: Sender<Result<OcrQueue, StoreError>>,
    },
    /// One content's location by item id and MIME name (already alias-resolved): inline bytes or
    /// the blob path (TASK-3.1.2's `ReadContent`).
    ContentLocation {
        id: i64,
        mime_type: String,
        reply: Sender<Result<Option<ContentLocation>, StoreError>>,
    },
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    ExecuteForTest {
        sql: String,
        reply: Sender<Result<usize, StoreError>>,
    },
}

fn channel_closed() -> StoreError {
    StoreError::Io {
        path: PathBuf::from("store-worker"),
        source: std::io::Error::new(
            std::io::ErrorKind::BrokenPipe,
            "store worker channel closed",
        ),
    }
}

pub struct BoxedReader(pub Box<dyn SelectionReader + Send>);

impl SelectionReader for BoxedReader {
    fn read(&mut self, serial: u64, mime: &str) -> Result<Vec<u8>, ReadError> {
        self.0.read(serial, mime)
    }
}

/// Handle to the read-only, non-sweeping reader thread.
#[derive(Clone)]
pub struct StoreReaderHandle {
    tx: Sender<ReaderRequest>,
}

impl StoreReaderHandle {
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn new_mock(tx: Sender<ReaderRequest>) -> Self {
        Self { tx }
    }

    pub async fn load_item(
        &self,
        id: i64,
        with_values: bool,
    ) -> Result<Option<StoredItem>, StoreError> {
        let (reply_tx, reply_rx) = async_channel::bounded(1);
        self.tx
            .send(ReaderRequest::LoadItem {
                id,
                with_values,
                reply: reply_tx,
            })
            .await
            .map_err(|_| channel_closed())?;
        reply_rx.recv().await.map_err(|_| channel_closed())?
    }

    pub fn load_item_blocking(
        &self,
        id: i64,
        with_values: bool,
    ) -> Result<Option<StoredItem>, StoreError> {
        let (reply_tx, reply_rx) = async_channel::bounded(1);
        self.tx
            .send_blocking(ReaderRequest::LoadItem {
                id,
                with_values,
                reply: reply_tx,
            })
            .map_err(|_| channel_closed())?;
        reply_rx.recv_blocking().map_err(|_| channel_closed())?
    }

    pub async fn read_content(&self, id: i64, mime_type: &str) -> Result<Vec<u8>, StoreError> {
        let (reply_tx, reply_rx) = async_channel::bounded(1);
        self.tx
            .send(ReaderRequest::ReadContent {
                id,
                mime_type: mime_type.to_string(),
                reply: reply_tx,
            })
            .await
            .map_err(|_| channel_closed())?;
        reply_rx.recv().await.map_err(|_| channel_closed())?
    }

    pub async fn read_content_by_hash(
        &self,
        hash: [u8; 32],
        mime_type: &str,
    ) -> Result<Vec<u8>, StoreError> {
        let (reply_tx, reply_rx) = async_channel::bounded(1);
        self.tx
            .send(ReaderRequest::ReadContentByHash {
                hash,
                mime_type: mime_type.to_string(),
                reply: reply_tx,
            })
            .await
            .map_err(|_| channel_closed())?;
        reply_rx.recv().await.map_err(|_| channel_closed())?
    }

    pub fn read_content_blocking(&self, id: i64, mime_type: &str) -> Result<Vec<u8>, StoreError> {
        let (reply_tx, reply_rx) = async_channel::bounded(1);
        self.tx
            .send_blocking(ReaderRequest::ReadContent {
                id,
                mime_type: mime_type.to_string(),
                reply: reply_tx,
            })
            .map_err(|_| channel_closed())?;
        reply_rx.recv_blocking().map_err(|_| channel_closed())?
    }

    pub async fn content_location(
        &self,
        id: i64,
        mime_type: &str,
    ) -> Result<Option<ContentLocation>, StoreError> {
        let (reply_tx, reply_rx) = async_channel::bounded(1);
        self.tx
            .send(ReaderRequest::ContentLocation {
                id,
                mime_type: mime_type.to_string(),
                reply: reply_tx,
            })
            .await
            .map_err(|_| channel_closed())?;
        reply_rx.recv().await.map_err(|_| channel_closed())?
    }

    pub fn ocr_queue_blocking(&self, limit: usize) -> Result<Vec<(i64, [u8; 32])>, StoreError> {
        let (reply_tx, reply_rx) = async_channel::bounded(1);
        self.tx
            .send_blocking(ReaderRequest::OcrQueue {
                limit,
                reply: reply_tx,
            })
            .map_err(|_| channel_closed())?;
        reply_rx.recv_blocking().map_err(|_| channel_closed())?
    }

    pub fn read_content_by_hash_blocking(
        &self,
        hash: [u8; 32],
        mime_type: &str,
    ) -> Result<Vec<u8>, StoreError> {
        let (reply_tx, reply_rx) = async_channel::bounded(1);
        self.tx
            .send_blocking(ReaderRequest::ReadContentByHash {
                hash,
                mime_type: mime_type.to_string(),
                reply: reply_tx,
            })
            .map_err(|_| channel_closed())?;
        reply_rx.recv_blocking().map_err(|_| channel_closed())?
    }

    pub fn content_location_blocking(
        &self,
        id: i64,
        mime_type: &str,
    ) -> Result<Option<ContentLocation>, StoreError> {
        let (reply_tx, reply_rx) = async_channel::bounded(1);
        self.tx
            .send_blocking(ReaderRequest::ContentLocation {
                id,
                mime_type: mime_type.to_string(),
                reply: reply_tx,
            })
            .map_err(|_| channel_closed())?;
        reply_rx.recv_blocking().map_err(|_| channel_closed())?
    }

    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn execute_for_test(&self, sql: &str) -> Result<usize, StoreError> {
        let (reply_tx, reply_rx) = async_channel::bounded(1);
        self.tx
            .send_blocking(ReaderRequest::ExecuteForTest {
                sql: sql.to_string(),
                reply: reply_tx,
            })
            .map_err(|_| channel_closed())?;
        reply_rx.recv_blocking().map_err(|_| channel_closed())?
    }
}

/// Receivers produced by [`start_store_worker`].
pub struct StoreWorkerReceivers {
    pub snapshot_rx: Receiver<Arc<Snapshot>>,
    pub capture_rx: Receiver<(CaptureOutcome, Option<SettingsEffect>)>,
    /// Fires after an image item is stored: the OCR worker blocks on it (idle = no timer).
    pub ocr_rx: Receiver<()>,
    /// The set-aside corrupt store after open, *Delete* or Clear all (TASK-3.2.3).
    pub set_aside_rx: Receiver<Option<PathBuf>>,
}

struct StoreWorkerInner {
    tx: Sender<WorkerRequest>,
    event_sender: EventSender,
    reader: StoreReaderHandle,
    join_handle: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl Drop for StoreWorkerInner {
    fn drop(&mut self) {
        self.reader.tx.close();
        self.tx.close();
        self.event_sender.wake.signal();
    }
}

/// Handle to the running store worker thread.
#[derive(Clone)]
pub struct StoreWorkerHandle(Arc<StoreWorkerInner>);

impl StoreWorkerHandle {
    pub fn event_sender(&self) -> EventSender {
        self.0.event_sender.clone()
    }

    pub fn reader(&self) -> &StoreReaderHandle {
        &self.0.reader
    }

    #[allow(clippy::result_large_err)]
    pub fn send_blocking(
        &self,
        event: SelectionEvent,
        settings: CaptureSettings,
    ) -> Result<(), async_channel::SendError<(SelectionEvent, CaptureSettings)>> {
        self.0.event_sender.send_blocking(event, settings)
    }

    /// §5.3 rule 6: rebuild titles on the writer thread; returns how many changed.
    pub fn regenerate_titles_blocking(
        &self,
        show_special_symbols: bool,
    ) -> Result<usize, StoreError> {
        let (reply_tx, reply_rx) = async_channel::bounded(1);
        self.0
            .tx
            .send_blocking(WorkerRequest::Command {
                command: StoreCommand::RegenerateTitles {
                    show_special_symbols,
                },
                reply: reply_tx,
            })
            .map_err(|_| channel_closed())?;
        match reply_rx.recv_blocking().map_err(|_| channel_closed())?? {
            CommandOutcome::RegenerateTitles(count) => Ok(count),
            _ => Err(channel_closed()),
        }
    }

    /// The banner's *Delete*: remove the set-aside corrupt store (TASK-3.2.3, C-010).
    pub fn delete_set_aside_blocking(&self) -> Result<usize, StoreError> {
        let (reply_tx, reply_rx) = async_channel::bounded(1);
        self.0
            .tx
            .send_blocking(WorkerRequest::Command {
                command: StoreCommand::DeleteSetAside,
                reply: reply_tx,
            })
            .map_err(|_| channel_closed())?;
        match reply_rx.recv_blocking().map_err(|_| channel_closed())?? {
            CommandOutcome::DeleteSetAside(removed) => Ok(removed),
            _ => Err(channel_closed()),
        }
    }

    /// §5.3-A: the OCR worker's write, answered by the store worker (ADR-010 — one writer).
    pub fn set_ocr_title_blocking(
        &self,
        id: i64,
        text: Option<String>,
    ) -> Result<bool, StoreError> {
        let (reply_tx, reply_rx) = async_channel::bounded(1);
        self.0
            .tx
            .send_blocking(WorkerRequest::Command {
                command: StoreCommand::SetOcrTitle { id, text },
                reply: reply_tx,
            })
            .map_err(|_| channel_closed())?;
        match reply_rx.recv_blocking().map_err(|_| channel_closed())?? {
            CommandOutcome::SetOcrTitle(changed) => Ok(changed),
            _ => Err(channel_closed()),
        }
    }

    pub async fn pin(&self, id: i64) -> Result<PinOutcome, StoreError> {
        let (reply_tx, reply_rx) = async_channel::bounded(1);
        self.0
            .tx
            .send(WorkerRequest::Command {
                command: StoreCommand::Pin(id),
                reply: reply_tx,
            })
            .await
            .map_err(|_| channel_closed())?;
        match reply_rx.recv().await.map_err(|_| channel_closed())? {
            Ok(CommandOutcome::Pin(outcome)) => Ok(outcome),
            Ok(_) => unreachable!(),
            Err(e) => Err(e),
        }
    }

    pub fn pin_blocking(&self, id: i64) -> Result<PinOutcome, StoreError> {
        let (reply_tx, reply_rx) = async_channel::bounded(1);
        self.0
            .tx
            .send_blocking(WorkerRequest::Command {
                command: StoreCommand::Pin(id),
                reply: reply_tx,
            })
            .map_err(|_| channel_closed())?;
        match reply_rx.recv_blocking().map_err(|_| channel_closed())? {
            Ok(CommandOutcome::Pin(outcome)) => Ok(outcome),
            Ok(_) => unreachable!(),
            Err(e) => Err(e),
        }
    }

    pub async fn move_pin(&self, from: usize, to: usize) -> Result<bool, StoreError> {
        let (reply_tx, reply_rx) = async_channel::bounded(1);
        self.0
            .tx
            .send(WorkerRequest::Command {
                command: StoreCommand::MovePin { from, to },
                reply: reply_tx,
            })
            .await
            .map_err(|_| channel_closed())?;
        match reply_rx.recv().await.map_err(|_| channel_closed())? {
            Ok(CommandOutcome::MovePin(changed)) => Ok(changed),
            Ok(_) => unreachable!(),
            Err(e) => Err(e),
        }
    }

    pub async fn unpin(&self, id: i64) -> Result<bool, StoreError> {
        let (reply_tx, reply_rx) = async_channel::bounded(1);
        self.0
            .tx
            .send(WorkerRequest::Command {
                command: StoreCommand::Unpin(id),
                reply: reply_tx,
            })
            .await
            .map_err(|_| channel_closed())?;
        match reply_rx.recv().await.map_err(|_| channel_closed())? {
            Ok(CommandOutcome::Unpin(outcome)) => Ok(outcome),
            Ok(_) => unreachable!(),
            Err(e) => Err(e),
        }
    }

    pub fn unpin_blocking(&self, id: i64) -> Result<bool, StoreError> {
        let (reply_tx, reply_rx) = async_channel::bounded(1);
        self.0
            .tx
            .send_blocking(WorkerRequest::Command {
                command: StoreCommand::Unpin(id),
                reply: reply_tx,
            })
            .map_err(|_| channel_closed())?;
        match reply_rx.recv_blocking().map_err(|_| channel_closed())? {
            Ok(CommandOutcome::Unpin(outcome)) => Ok(outcome),
            Ok(_) => unreachable!(),
            Err(e) => Err(e),
        }
    }

    pub async fn delete(&self, id: i64) -> Result<bool, StoreError> {
        let (reply_tx, reply_rx) = async_channel::bounded(1);
        self.0
            .tx
            .send(WorkerRequest::Command {
                command: StoreCommand::Delete(id),
                reply: reply_tx,
            })
            .await
            .map_err(|_| channel_closed())?;
        match reply_rx.recv().await.map_err(|_| channel_closed())? {
            Ok(CommandOutcome::Delete(outcome)) => Ok(outcome),
            Ok(_) => unreachable!(),
            Err(e) => Err(e),
        }
    }

    pub fn delete_blocking(&self, id: i64) -> Result<bool, StoreError> {
        let (reply_tx, reply_rx) = async_channel::bounded(1);
        self.0
            .tx
            .send_blocking(WorkerRequest::Command {
                command: StoreCommand::Delete(id),
                reply: reply_tx,
            })
            .map_err(|_| channel_closed())?;
        match reply_rx.recv_blocking().map_err(|_| channel_closed())? {
            Ok(CommandOutcome::Delete(outcome)) => Ok(outcome),
            Ok(_) => unreachable!(),
            Err(e) => Err(e),
        }
    }

    pub async fn edit(
        &self,
        id: i64,
        edit: Edit,
        show_special_symbols: bool,
        image_label: String,
    ) -> Result<EditOutcome, StoreError> {
        let (reply_tx, reply_rx) = async_channel::bounded(1);
        self.0
            .tx
            .send(WorkerRequest::Command {
                command: StoreCommand::Edit {
                    id,
                    edit,
                    show_special_symbols,
                    image_label,
                },
                reply: reply_tx,
            })
            .await
            .map_err(|_| channel_closed())?;
        match reply_rx.recv().await.map_err(|_| channel_closed())? {
            Ok(CommandOutcome::Edit(outcome)) => Ok(outcome),
            Ok(_) => unreachable!(),
            Err(e) => Err(e),
        }
    }

    pub fn edit_blocking(
        &self,
        id: i64,
        edit: Edit,
        show_special_symbols: bool,
        image_label: String,
    ) -> Result<EditOutcome, StoreError> {
        let (reply_tx, reply_rx) = async_channel::bounded(1);
        self.0
            .tx
            .send_blocking(WorkerRequest::Command {
                command: StoreCommand::Edit {
                    id,
                    edit,
                    show_special_symbols,
                    image_label,
                },
                reply: reply_tx,
            })
            .map_err(|_| channel_closed())?;
        match reply_rx.recv_blocking().map_err(|_| channel_closed())? {
            Ok(CommandOutcome::Edit(outcome)) => Ok(outcome),
            Ok(_) => unreachable!(),
            Err(e) => Err(e),
        }
    }

    pub async fn clear(&self) -> Result<ClearOutcome, StoreError> {
        let (reply_tx, reply_rx) = async_channel::bounded(1);
        self.0
            .tx
            .send(WorkerRequest::Command {
                command: StoreCommand::Clear,
                reply: reply_tx,
            })
            .await
            .map_err(|_| channel_closed())?;
        match reply_rx.recv().await.map_err(|_| channel_closed())? {
            Ok(CommandOutcome::Clear(outcome)) => Ok(outcome),
            Ok(_) => unreachable!(),
            Err(e) => Err(e),
        }
    }

    pub fn clear_blocking(&self) -> Result<ClearOutcome, StoreError> {
        let (reply_tx, reply_rx) = async_channel::bounded(1);
        self.0
            .tx
            .send_blocking(WorkerRequest::Command {
                command: StoreCommand::Clear,
                reply: reply_tx,
            })
            .map_err(|_| channel_closed())?;
        match reply_rx.recv_blocking().map_err(|_| channel_closed())? {
            Ok(CommandOutcome::Clear(outcome)) => Ok(outcome),
            Ok(_) => unreachable!(),
            Err(e) => Err(e),
        }
    }

    pub async fn clear_all(&self) -> Result<ClearOutcome, StoreError> {
        let (reply_tx, reply_rx) = async_channel::bounded(1);
        self.0
            .tx
            .send(WorkerRequest::Command {
                command: StoreCommand::ClearAll,
                reply: reply_tx,
            })
            .await
            .map_err(|_| channel_closed())?;
        match reply_rx.recv().await.map_err(|_| channel_closed())? {
            Ok(CommandOutcome::ClearAll(outcome)) => Ok(outcome),
            Ok(_) => unreachable!(),
            Err(e) => Err(e),
        }
    }

    pub fn clear_all_blocking(&self) -> Result<ClearOutcome, StoreError> {
        let (reply_tx, reply_rx) = async_channel::bounded(1);
        self.0
            .tx
            .send_blocking(WorkerRequest::Command {
                command: StoreCommand::ClearAll,
                reply: reply_tx,
            })
            .map_err(|_| channel_closed())?;
        match reply_rx.recv_blocking().map_err(|_| channel_closed())? {
            Ok(CommandOutcome::ClearAll(outcome)) => Ok(outcome),
            Ok(_) => unreachable!(),
            Err(e) => Err(e),
        }
    }

    pub fn set_history_settings(&self, settings: HistorySettings) {
        self.0.event_sender.set_history_settings(settings);
    }

    pub fn set_pin_alphabet(&self, alphabet: Vec<char>) {
        let _ = self
            .0
            .tx
            .send_blocking(WorkerRequest::SetPinAlphabet(alphabet));
    }

    pub fn attach_reader(&self, reader: Box<dyn SelectionReader + Send>) {
        let factory: ReaderFactory = Box::new(move |_| reader);
        let _ = self
            .0
            .tx
            .send_blocking(WorkerRequest::AttachReader(factory));
    }

    pub fn attach_reader_with_queue_check<F, R>(&self, factory: F)
    where
        F: FnOnce(Arc<dyn Fn() -> bool + Send + Sync>) -> R + Send + 'static,
        R: SelectionReader + Send + 'static,
    {
        let factory: ReaderFactory = Box::new(move |check| Box::new(factory(check)));
        let _ = self
            .0
            .tx
            .send_blocking(WorkerRequest::AttachReader(factory));
    }

    pub fn attach_gnome_reader(
        &self,
        connection: zbus::Connection,
        trusted_unique_name: UniqueName<'static>,
    ) {
        let _ = self.0.tx.send_blocking(WorkerRequest::AttachGnomeReader {
            connection,
            trusted_unique_name,
        });
    }

    #[cfg(feature = "kde")]
    pub fn attach_kde_reader(&self, reader: crate::kde::capture::KdeReader) {
        let _ = self
            .0
            .tx
            .send_blocking(WorkerRequest::AttachKdeReader(reader));
    }

    pub fn detach_reader(&self) {
        let _ = self.0.tx.send_blocking(WorkerRequest::DetachReader);
    }

    pub fn notify_reader_finished(&self) {
        let _ = self.0.tx.send_blocking(WorkerRequest::NotifyReaderFinished);
    }

    pub fn stop(&self) -> StoppedWorker {
        self.0.reader.tx.close();
        self.0.tx.close();
        self.0.event_sender.wake.signal();
        let handle = self
            .0
            .join_handle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        StoppedWorker(handle)
    }

    pub fn stop_and_join(&self) {
        self.stop().join();
    }
}

/// The worker thread after [`StoreWorkerHandle::stop`]: allows joining the stopped worker.
pub struct StoppedWorker(pub(crate) Option<std::thread::JoinHandle<()>>);

impl StoppedWorker {
    pub fn join(mut self) {
        if let Some(handle) = self.0.take() {
            let _ = handle.join();
        }
    }
}

fn publish_snapshot(history: &History, generation: &mut u64, snapshot_tx: &Sender<Arc<Snapshot>>) {
    match history.summaries() {
        Ok(rows) => {
            *generation += 1;
            let snapshot = Arc::new(Snapshot {
                generation: *generation,
                rows,
            });
            let _ = snapshot_tx.send_blocking(snapshot);
        }
        Err(e) => {
            tracing::warn!(kind = e.kind(), "failed to build snapshot summaries");
        }
    }
}

/// Spawns the store worker thread (`coppy-store`) and the reader thread (`coppy-store-read`).
pub fn start_store_worker(
    data_dir: PathBuf,
    history_settings: HistorySettings,
) -> Result<(StoreWorkerHandle, StoreWorkerReceivers), StoreError> {
    let (worker_tx, worker_rx) = async_channel::unbounded::<WorkerRequest>();
    let (snapshot_tx, snapshot_rx) = async_channel::unbounded::<Arc<Snapshot>>();
    let (capture_tx, capture_rx) = async_channel::unbounded();
    let (ocr_tx, ocr_rx) = async_channel::unbounded();
    let (set_aside_tx, set_aside_rx) = async_channel::unbounded();

    let (reader_tx, reader_rx) = async_channel::unbounded::<ReaderRequest>();

    let wake = Wake::new().map_err(|source| StoreError::Io {
        path: data_dir.clone(),
        source,
    })?;

    let pending_queue = Arc::new(Mutex::new(VecDeque::<WorkerRequest>::new()));

    let worker_wake = wake.clone();
    let worker_pending = Arc::clone(&pending_queue);
    let worker_dir = data_dir.clone();
    let worker_snapshot_tx = snapshot_tx.clone();
    let worker_capture_tx = capture_tx.clone();
    let worker_ocr_tx = ocr_tx.clone();
    let worker_set_aside_tx = set_aside_tx.clone();
    let worker_rx_loop = worker_rx.clone();

    let reader_notify_tx = worker_tx.clone();
    let reader_dir = data_dir.clone();

    // Spawn reader thread
    let _reader_thread = std::thread::Builder::new()
        .name("coppy-store-read".to_string())
        .spawn(move || {
            let mut store: Option<Store> = None;

            while let Ok(req) = reader_rx.recv_blocking() {
                if store.is_none() {
                    match Store::open_reader(&reader_dir) {
                        Ok(s) => {
                            store = Some(s);
                        }
                        Err(e) => {
                            match req {
                                ReaderRequest::LoadItem { reply, .. } => {
                                    let _ = reply.send_blocking(Err(e));
                                }
                                ReaderRequest::ReadContent { reply, .. }
                                | ReaderRequest::ReadContentByHash { reply, .. } => {
                                    let _ = reply.send_blocking(Err(e));
                                }
                                ReaderRequest::ContentLocation { reply, .. } => {
                                    let _ = reply.send_blocking(Err(e));
                                }
                                ReaderRequest::OcrQueue { reply, .. } => {
                                    let _ = reply.send_blocking(Err(e));
                                }
                                #[cfg(any(test, feature = "test-support"))]
                                ReaderRequest::ExecuteForTest { reply, .. } => {
                                    let _ = reply.send_blocking(Err(e));
                                }
                            }
                            let _ =
                                reader_notify_tx.send_blocking(WorkerRequest::NotifyReaderFinished);
                            continue;
                        }
                    }
                }

                let Some(s) = store.as_ref() else {
                    let err = StoreError::Io {
                        path: PathBuf::from("history.sqlite3"),
                        source: std::io::Error::new(
                            std::io::ErrorKind::NotFound,
                            "reader store is not open",
                        ),
                    };
                    match req {
                        ReaderRequest::LoadItem { reply, .. } => {
                            let _ = reply.send_blocking(Err(err));
                        }
                        ReaderRequest::ReadContent { reply, .. }
                        | ReaderRequest::ReadContentByHash { reply, .. } => {
                            let _ = reply.send_blocking(Err(err));
                        }
                        ReaderRequest::ContentLocation { reply, .. } => {
                            let _ = reply.send_blocking(Err(err));
                        }
                        ReaderRequest::OcrQueue { reply, .. } => {
                            let _ = reply.send_blocking(Err(err));
                        }
                        #[cfg(any(test, feature = "test-support"))]
                        ReaderRequest::ExecuteForTest { reply, .. } => {
                            let _ = reply.send_blocking(Err(err));
                        }
                    }
                    continue;
                };
                match req {
                    ReaderRequest::LoadItem {
                        id,
                        with_values,
                        reply,
                    } => {
                        let result = s.load_item(id, with_values);
                        let _ = reply.send_blocking(result);
                    }
                    ReaderRequest::ReadContent {
                        id,
                        mime_type,
                        reply,
                    } => {
                        let result = s.read_content(id, &mime_type);
                        let _ = reply.send_blocking(result);
                    }
                    ReaderRequest::ReadContentByHash {
                        hash,
                        mime_type,
                        reply,
                    } => {
                        let result = s.read_content_by_hash(&hash, &mime_type);
                        let _ = reply.send_blocking(result);
                    }
                    ReaderRequest::ContentLocation {
                        id,
                        mime_type,
                        reply,
                    } => {
                        let result = s.content_location(id, &mime_type);
                        let _ = reply.send_blocking(result);
                    }
                    ReaderRequest::OcrQueue { limit, reply } => {
                        let result = s.ocr_queue(limit);
                        let _ = reply.send_blocking(result);
                    }
                    #[cfg(any(test, feature = "test-support"))]
                    ReaderRequest::ExecuteForTest { sql, reply } => {
                        let result = s.connection().execute(&sql, []).map_err(StoreError::Sqlite);
                        let _ = reply.send_blocking(result);
                    }
                }
                let _ = reader_notify_tx.send_blocking(WorkerRequest::NotifyReaderFinished);
            }
        })
        .map_err(|e| StoreError::Io {
            path: data_dir.clone(),
            source: e,
        })?;

    // Spawn writer thread
    let join_handle = std::thread::Builder::new()
        .name("coppy-store".to_string())
        .spawn(move || {
            let clock = SystemClock;
            let mut current_settings = history_settings;
            let mut alphabet: Vec<char> = Vec::new();
            let mut generation: u64 = 0;
            let mut checkpoint_pending = false;

            let open = |settings: &HistorySettings| match History::open(
                &worker_dir,
                clock,
                settings.clone(),
            ) {
                Ok(h) => {
                    tracing::info!("store worker ready");
                    Ok(h)
                }
                Err(e) => {
                    tracing::error!(kind = e.kind(), "store worker cannot open store");
                    Err(e)
                }
            };

            let mut history = match open(&current_settings) {
                Ok(h) => {
                    alphabet = h.pin_alphabet().to_vec();
                    publish_snapshot(&h, &mut generation, &worker_snapshot_tx);
                    let _ = worker_set_aside_tx
                        .send_blocking(h.set_aside().map(std::path::Path::to_path_buf));
                    Some(h)
                }
                Err(e) => {
                    let _ = worker_capture_tx.send_blocking((CaptureOutcome::Paused(e), None));
                    None
                }
            };

            let mut reader: Option<BoxedReader> = None;

            loop {
                let next_req = {
                    let mut q = worker_pending
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    q.pop_front()
                };

                let req = match next_req {
                    Some(r) => r,
                    None => {
                        // Idle: what a trim deleted leaves the WAL too. Waiting for the queue to
                        // empty keeps a burst of copies to one checkpoint (C-099).
                        if let Some(h) = history.as_mut() {
                            checkpoint_pending |= h.take_trimmed();
                            if checkpoint_pending && worker_rx_loop.is_empty() {
                                checkpoint_pending = !try_checkpoint(h);
                            }
                        }
                        match worker_rx_loop.recv_blocking() {
                            Ok(r) => r,
                            Err(_) => break,
                        }
                    }
                };

                match req {
                    WorkerRequest::Capture { event, settings } => {
                        worker_wake.clear();

                        if history.is_none() {
                            match open(&current_settings) {
                                Ok(h) => {
                                    alphabet = h.pin_alphabet().to_vec();
                                    publish_snapshot(&h, &mut generation, &worker_snapshot_tx);
                                    let _ = worker_set_aside_tx.send_blocking(
                                        h.set_aside().map(std::path::Path::to_path_buf),
                                    );
                                    history = Some(h);
                                }
                                Err(e) => {
                                    if worker_capture_tx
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
                        let Some(r) = reader.as_mut() else {
                            continue;
                        };

                        let (outcome, effect) =
                            on_selection_changed(&event, &settings, r, h, &clock);
                        if matches!(outcome, CaptureOutcome::Stored { .. }) {
                            publish_snapshot(h, &mut generation, &worker_snapshot_tx);
                        }

                        if matches!(outcome, CaptureOutcome::Stored { .. })
                            && event
                                .mime_types
                                .iter()
                                .any(|mime| mime.starts_with("image/"))
                        {
                            let _ = worker_ocr_tx.try_send(());
                        }
                        if worker_capture_tx.send_blocking((outcome, effect)).is_err() {
                            break;
                        }
                    }
                    WorkerRequest::Command { command, reply } => {
                        if history.is_none() {
                            match open(&current_settings) {
                                Ok(h) => {
                                    alphabet = h.pin_alphabet().to_vec();
                                    publish_snapshot(&h, &mut generation, &worker_snapshot_tx);
                                    let _ = worker_set_aside_tx.send_blocking(
                                        h.set_aside().map(std::path::Path::to_path_buf),
                                    );
                                    history = Some(h);
                                }
                                Err(e) => {
                                    let _ = reply.send_blocking(Err(e));
                                    continue;
                                }
                            }
                        }

                        let Some(h) = history.as_mut() else { continue };
                        if checkpoint_pending {
                            checkpoint_pending = !try_checkpoint(h);
                        }
                        let res = execute_command(h, command, &alphabet);
                        let mutated = match &res {
                            Ok(CommandOutcome::Pin(PinOutcome::Pinned(_))) => true,
                            Ok(CommandOutcome::Unpin(true)) => true,
                            Ok(CommandOutcome::MovePin(true)) => true,
                            Ok(CommandOutcome::RegenerateTitles(count)) => *count > 0,
                            Ok(CommandOutcome::SetOcrTitle(true)) => true,
                            // A deleted or edited item's old bytes leave the database and the WAL
                            // now, not at some later checkpoint (§16.4, C-004).
                            Ok(CommandOutcome::Delete(true))
                            | Ok(CommandOutcome::Edit(EditOutcome::Saved)) => {
                                if !try_checkpoint(h) {
                                    checkpoint_pending = true;
                                }
                                true
                            }
                            Ok(CommandOutcome::Clear(co)) | Ok(CommandOutcome::ClearAll(co)) => {
                                if co.checkpoint == Checkpoint::Busy {
                                    checkpoint_pending = true;
                                }
                                true
                            }
                            _ => false,
                        };

                        if mutated {
                            publish_snapshot(h, &mut generation, &worker_snapshot_tx);
                        }
                        if matches!(
                            &res,
                            Ok(CommandOutcome::DeleteSetAside(_)) | Ok(CommandOutcome::ClearAll(_))
                        ) {
                            let _ = worker_set_aside_tx
                                .send_blocking(h.set_aside().map(std::path::Path::to_path_buf));
                        }
                        let _ = reply.send_blocking(res);
                    }
                    WorkerRequest::SetHistorySettings(new_settings) => {
                        if current_settings != new_settings {
                            current_settings = new_settings;
                            if let Some(h) = history.as_mut() {
                                h.set_settings(current_settings.clone());
                                publish_snapshot(h, &mut generation, &worker_snapshot_tx);
                            }
                        }
                    }
                    WorkerRequest::SetPinAlphabet(new_alphabet) => {
                        if alphabet != new_alphabet {
                            alphabet = new_alphabet.clone();
                            if let Some(h) = history.as_mut() {
                                h.set_pin_alphabet(new_alphabet);
                                publish_snapshot(h, &mut generation, &worker_snapshot_tx);
                            }
                        }
                    }
                    WorkerRequest::AttachReader(factory) => {
                        let q_pending = Arc::clone(&worker_pending);
                        let q_rx = worker_rx_loop.clone();
                        let queue_check = Arc::new(move || {
                            let mut q = q_pending
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            while let Ok(req) = q_rx.try_recv() {
                                q.push_back(req);
                            }
                            q.iter()
                                .any(|req| matches!(req, WorkerRequest::Capture { .. }))
                        });
                        reader = Some(BoxedReader(factory(queue_check)));
                        tracing::info!("capture attached");
                    }
                    WorkerRequest::AttachGnomeReader {
                        connection,
                        trusted_unique_name,
                    } => {
                        let q_pending = Arc::clone(&worker_pending);
                        let q_rx = worker_rx_loop.clone();
                        let queue_check = move || {
                            let mut q = q_pending
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            while let Ok(req) = q_rx.try_recv() {
                                q.push_back(req);
                            }
                            q.iter()
                                .any(|req| matches!(req, WorkerRequest::Capture { .. }))
                        };
                        let mut gnome_reader = GnomeReader::with_queue_check(
                            connection,
                            trusted_unique_name,
                            queue_check,
                        );
                        gnome_reader.set_wake(worker_wake.clone());
                        reader = Some(BoxedReader(Box::new(gnome_reader)));
                        tracing::info!("capture attached");
                    }
                    #[cfg(feature = "kde")]
                    WorkerRequest::AttachKdeReader(mut kde_reader) => {
                        let q_pending = Arc::clone(&worker_pending);
                        let q_rx = worker_rx_loop.clone();
                        kde_reader.set_queue_check(Box::new(move || {
                            let mut q = q_pending
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            while let Ok(req) = q_rx.try_recv() {
                                q.push_back(req);
                            }
                            q.iter()
                                .any(|req| matches!(req, WorkerRequest::Capture { .. }))
                        }));
                        kde_reader.set_wake(worker_wake.clone());
                        reader = Some(BoxedReader(Box::new(kde_reader)));
                        tracing::info!("capture attached");
                    }
                    WorkerRequest::DetachReader => {
                        reader = None;
                        tracing::info!("capture detached");
                    }
                    WorkerRequest::NotifyReaderFinished => {
                        if checkpoint_pending {
                            if let Some(h) = history.as_mut() {
                                checkpoint_pending = !try_checkpoint(h);
                            }
                        }
                    }
                }
            }
        })
        .map_err(|e| StoreError::Io {
            path: data_dir,
            source: e,
        })?;

    let event_sender = EventSender {
        tx: worker_tx.clone(),
        wake,
        history_settings: Arc::new(Mutex::new(None)),
    };

    Ok((
        StoreWorkerHandle(Arc::new(StoreWorkerInner {
            tx: worker_tx,
            event_sender,
            reader: StoreReaderHandle { tx: reader_tx },
            join_handle: Mutex::new(Some(join_handle)),
        })),
        StoreWorkerReceivers {
            snapshot_rx,
            capture_rx,
            ocr_rx,
            set_aside_rx,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    // The worker loop's own drop is covered by `tests/store_worker.rs`
    // (test_e1_regression_redundant_settings_do_not_republish_snapshots); this pins the sender's.
    #[test]
    fn the_sender_forwards_identical_history_settings_once() {
        let (tx, rx) = async_channel::unbounded();
        let sender = EventSender {
            tx,
            wake: Wake::new().unwrap_or_else(|error| panic!("wake pipe: {error}")),
            history_settings: Arc::new(Mutex::new(None)),
        };
        let settings = HistorySettings {
            history_size: 100,
            max_bytes: 1_048_576,
            sort_by: coppy_core::order::SortBy::LastCopiedAt,
            pin_to: coppy_core::order::PinTo::Top,
        };
        for _ in 0..5 {
            sender.set_history_settings(settings.clone());
        }
        let forwarded = std::iter::from_fn(|| rx.try_recv().ok())
            .filter(|request| matches!(request, WorkerRequest::SetHistorySettings(_)))
            .count();
        assert_eq!(forwarded, 1);
    }
}
