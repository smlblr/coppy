//! Coppy as the clipboard's owner without a focused window (TASK-5.3.2): a data-control source on the
//! capture thread's connection, whose bytes are read from the store for each paste.

use std::collections::HashMap;
use std::fs::File;
use std::io::Write;
use std::os::fd::OwnedFd;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use coppy_core::content::{COPPY_MARKER, TEXT_PLAIN_NAMES};
use coppy_core::select::{OfferEntry, OfferSource, gnome_copied_files, write_back_offer};
use coppy_core::store::StoredItem;
use rustix::event::{PollFd, PollFlags, Timespec, poll};

use super::capture::Request;
use crate::gnome::capture::Wake;
use crate::store_worker::StoreReaderHandle;

/// A reader that takes nothing for this long is given up, as `ReadContent` does.
const WRITE_STALL: Duration = Duration::from_secs(30);
/// However slowly a reader takes it: a place among the writers is not held for hours.
const WRITE_LIMIT: Duration = Duration::from_secs(300);
/// At most `PIPE_BUF`: a ready pipe takes that much without blocking.
const WRITE_CHUNK: usize = 4096;
const MAX_WRITERS: usize = 16;
/// How long the compositor may take to answer.
const OWN_LIMIT: Duration = Duration::from_secs(2);

/// What Coppy offers; an item's bytes stay in the store until somebody pastes.
pub struct Offered {
    entries: Vec<OfferEntry>,
    /// By hash: the recapture of the offer merges the item into a new id (§5.2).
    hashes: HashMap<String, [u8; 32]>,
    reader: Option<StoreReaderHandle>,
}

impl Offered {
    pub fn item(item: &StoredItem, reader: StoreReaderHandle) -> Self {
        Self {
            entries: write_back_offer(item, false),
            hashes: item
                .contents
                .iter()
                .map(|content| (content.mime_type.clone(), content.hash))
                .collect(),
            reader: Some(reader),
        }
    }

    /// Zero bytes of text. Without an owner the clipboard would be filled again by Plasma's own (C-114).
    pub fn nothing() -> Self {
        let text = TEXT_PLAIN_NAMES.iter().map(|name| OfferEntry {
            mime_type: (*name).to_string(),
            source: OfferSource::Derived(Vec::new()),
        });
        let marker = OfferEntry {
            mime_type: COPPY_MARKER.to_string(),
            source: OfferSource::Marker,
        };
        Self {
            entries: text.chain([marker]).collect(),
            hashes: HashMap::new(),
            reader: None,
        }
    }

    pub(super) fn types(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(|entry| entry.mime_type.as_str())
    }

    fn bytes(&self, mime_type: &str) -> Option<Vec<u8>> {
        let entry = self.entries.iter().find(|e| e.mime_type == mime_type)?;
        match &entry.source {
            OfferSource::Derived(bytes) => Some(bytes.clone()),
            OfferSource::Marker => Some(Vec::new()),
            OfferSource::Stored { mime_type } => self.stored(mime_type),
            OfferSource::GnomeCopiedFilesFrom { mime_type } => {
                self.stored(mime_type).map(|list| gnome_copied_files(&list))
            }
        }
    }

    fn stored(&self, mime_type: &str) -> Option<Vec<u8>> {
        let hash = self.hashes.get(mime_type)?;
        let read = self
            .reader
            .as_ref()?
            .read_content_by_hash_blocking(*hash, mime_type);
        read.inspect_err(|error| tracing::warn!(kind = error.kind(), "kde clipboard: read failed"))
            .ok()
    }
}

static WRITERS: AtomicUsize = AtomicUsize::new(0);

struct Writer;

impl Writer {
    fn take() -> Option<Self> {
        let writer = Self;
        (WRITERS.fetch_add(1, Ordering::SeqCst) < MAX_WRITERS).then_some(writer)
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        WRITERS.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Answers one paste on a thread of its own: a slow reader must not hold up capture.
pub(super) fn serve(offered: &Arc<Offered>, mime_type: String, fd: OwnedFd) {
    let Some(writer) = Writer::take() else {
        tracing::warn!("kde clipboard: {MAX_WRITERS} pastes are already running");
        return;
    };
    let offered = offered.clone();
    let spawned = std::thread::Builder::new()
        .name("coppy-kde-serve".to_string())
        .spawn(move || {
            let _writer = writer;
            if let Some(bytes) = offered.bytes(&mime_type) {
                if let Err(error) = write_out(File::from(fd), &bytes, WRITE_STALL, WRITE_LIMIT) {
                    tracing::info!(kind = ?error.kind(), "kde clipboard: a paste ended early");
                }
            }
        });
    if let Err(error) = spawned {
        tracing::warn!("kde clipboard: {error}");
    }
}

fn write_out(
    mut file: File,
    mut bytes: &[u8],
    stall: Duration,
    limit: Duration,
) -> std::io::Result<()> {
    // Two pastes may share one pipe, and then a ready pipe can be full again before the write.
    rustix::io::ioctl_fionbio(&file, true)?;
    let started = Instant::now();
    let timeout = Timespec {
        tv_sec: stall.as_secs() as i64,
        tv_nsec: i64::from(stall.subsec_nanos()),
    };
    while !bytes.is_empty() {
        if started.elapsed() >= limit {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        let mut fds = [PollFd::new(&file, PollFlags::OUT)];
        match poll(&mut fds, Some(&timeout)) {
            Ok(0) => return Err(std::io::ErrorKind::TimedOut.into()),
            Ok(_) => {}
            Err(rustix::io::Errno::INTR) => continue,
            Err(error) => return Err(error.into()),
        }
        match file.write(&bytes[..bytes.len().min(WRITE_CHUNK)]) {
            Ok(written) => bytes = &bytes[written..],
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                ) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

pub(crate) struct OwnRequest {
    pub(super) offered: Arc<Offered>,
    pub(super) reply: async_channel::Sender<bool>,
}

/// Puts something on the clipboard without focus, through the capture thread.
#[derive(Clone)]
pub struct Clipboard {
    requests: mpsc::Sender<Request>,
    wake: Wake,
}

impl Clipboard {
    pub(super) fn new(requests: mpsc::Sender<Request>, wake: Wake) -> Self {
        Self { requests, wake }
    }

    /// `false`: there is no connection to KWin's clipboard now (§15 item 26).
    pub async fn offer(&self, offered: Offered) -> bool {
        let (reply, answer) = async_channel::bounded(1);
        let request = Request::Own(OwnRequest {
            offered: Arc::new(offered),
            reply,
        });
        if self.requests.send(request).is_err() {
            return false;
        }
        self.wake.signal();
        let late = async {
            async_io::Timer::after(OWN_LIMIT).await;
            false
        };
        futures_lite::future::or(async { answer.recv().await.unwrap_or(false) }, late).await
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn an_empty_clipboard_is_zero_bytes_marked_as_coppys() {
        let nothing = Offered::nothing();
        assert!(nothing.types().any(|name| name == COPPY_MARKER));
        for name in TEXT_PLAIN_NAMES {
            assert_eq!(nothing.bytes(name), Some(Vec::new()), "{name}");
        }
        assert_eq!(nothing.bytes("text/html"), None);
    }

    #[test]
    fn a_file_item_offers_the_write_back_types_and_derives_the_file_managers_form() {
        use crate::store_worker::ReaderRequest;
        let item = StoredItem {
            id: 1,
            application: None,
            first_copied_at: 0,
            last_copied_at: 0,
            number_of_copies: 1,
            pin: None,
            title: "one.txt".into(),
            title_is_alias: false,
            contents: vec![coppy_core::store::StoredContent {
                mime_type: "text/uri-list".into(),
                hash: [7; 32],
                size: 21,
                value: None,
            }],
        };
        let (requests, asked) = async_channel::unbounded();
        let store = std::thread::spawn(move || {
            while let Ok(request) = asked.recv_blocking() {
                let ReaderRequest::ReadContentByHash {
                    hash,
                    mime_type,
                    reply,
                } = request
                else {
                    panic!("another request");
                };
                assert_eq!((hash, mime_type.as_str()), ([7; 32], "text/uri-list"));
                reply
                    .send_blocking(Ok(b"file:///tmp/one.txt\r\n".to_vec()))
                    .unwrap();
            }
        });
        let offered = Offered::item(&item, StoreReaderHandle::new_mock(requests));
        let expected = write_back_offer(&item, false);
        assert!(
            offered
                .types()
                .eq(expected.iter().map(|e| e.mime_type.as_str()))
        );
        assert_eq!(
            offered.bytes("x-special/gnome-copied-files").unwrap(),
            b"copy\nfile:///tmp/one.txt"
        );
        assert_eq!(
            offered.bytes("text/uri-list").unwrap(),
            b"file:///tmp/one.txt\r\n"
        );
        drop(offered);
        store.join().unwrap();
    }

    #[test]
    fn a_reader_that_takes_nothing_is_given_up() {
        let (_reader, writer) = std::io::pipe().unwrap();
        let started = Instant::now();
        let error = write_out(
            File::from(OwnedFd::from(writer)),
            &vec![7; 1024 * 1024],
            Duration::from_millis(50),
            WRITE_LIMIT,
        )
        .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn a_reader_that_trickles_is_given_up_at_the_limit() {
        let (mut reader, writer) = std::io::pipe().unwrap();
        let trickle = std::thread::spawn(move || {
            let mut chunk = [0; 4096];
            while reader.read(&mut chunk).unwrap() > 0 {
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        let error = write_out(
            File::from(OwnedFd::from(writer)),
            &vec![7; 4 * 1024 * 1024],
            Duration::from_secs(5),
            Duration::from_millis(200),
        )
        .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        trickle.join().unwrap();
    }

    #[test]
    fn a_large_content_arrives_whole() {
        let (mut reader, writer) = std::io::pipe().unwrap();
        let sent: Vec<u8> = (0..1_000_003u32).map(|i| i as u8).collect();
        let expected = sent.clone();
        let write = std::thread::spawn(move || {
            write_out(
                File::from(OwnedFd::from(writer)),
                &sent,
                WRITE_STALL,
                WRITE_LIMIT,
            )
        });
        let mut got = Vec::new();
        reader.read_to_end(&mut got).unwrap();
        write.join().unwrap().unwrap();
        assert!(got == expected);
    }
}
