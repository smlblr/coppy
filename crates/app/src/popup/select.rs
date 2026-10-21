//! Selection flow, write-back content provider and paste delivery (TASK-2.3.3; PROJECT-PLAN §5.7, §5.8).

use gettextrs::gettext;
use gtk4::gdk;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use gtk4::subclass::prelude::*;
use libadwaita as adw;
use linuxxy_core::content::{LINUXXY_MARKER, TEXT_PLAIN_NAMES};
use linuxxy_core::select::{Action, Modifiers, OfferEntry, OfferSource, action_for};
use linuxxy_desktop::popup::{PasteDelivery, PasteOutcome, deliver_paste};
use linuxxy_desktop::store_worker::StoreReaderHandle;

use super::list::{RowObject, SelectionTarget};

/// Read-only view of a row summary required for selection decisions.
pub trait RowSummaryView {
    fn is_pinned(&self) -> bool;
    fn id(&self) -> i64;
}

impl RowSummaryView for RowObject {
    fn is_pinned(&self) -> bool {
        self.is_pinned()
    }
    fn id(&self) -> i64 {
        self.id()
    }
}

/// The pure decision of what to execute on selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectionDecision {
    Item { id: i64, action: Action },
    CopyQuery { query: String },
    None,
}

/// Decides what should be selected/copied based on current selection, query and modifier keys.
pub fn decide_selection<R: RowSummaryView>(
    target: SelectionTarget,
    all_row_objects: &[R],
    query: &str,
    mods: Modifiers,
    paste_by_default: bool,
    remove_formatting_by_default: bool,
) -> SelectionDecision {
    let resolved_id = match target {
        SelectionTarget::Pin(idx) => all_row_objects
            .iter()
            .filter(|r| r.is_pinned())
            .nth(idx)
            .map(|r| r.id()),
        SelectionTarget::History(idx) => all_row_objects
            .iter()
            .filter(|r| !r.is_pinned())
            .nth(idx)
            .map(|r| r.id()),
        SelectionTarget::Footer(_) | SelectionTarget::None => None,
    };

    if let Some(id) = resolved_id {
        let action = action_for(mods, paste_by_default, remove_formatting_by_default);
        SelectionDecision::Item { id, action }
    } else if !query.trim().is_empty() {
        SelectionDecision::CopyQuery {
            query: query.to_string(),
        }
    } else {
        SelectionDecision::None
    }
}

/// Decides paste delivery from an optional backend paste outcome and token presence.
pub fn decide_paste_delivery(outcome: Option<PasteOutcome>, has_token: bool) -> PasteDelivery {
    if !has_token || outcome.is_none() {
        return PasteDelivery::NotifyFailed;
    }
    deliver_paste(outcome.unwrap_or(PasteOutcome::Failed))
}

mod imp {
    use super::*;
    use std::cell::RefCell;

    #[derive(Default)]
    pub struct LinuxxyContentProvider {
        pub(super) offer: RefCell<Vec<OfferEntry>>,
        pub(super) item_id: RefCell<Option<i64>>,
        pub(super) reader: RefCell<Option<StoreReaderHandle>>,
        pub(super) hashes: RefCell<std::collections::HashMap<String, [u8; 32]>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for LinuxxyContentProvider {
        const NAME: &'static str = "LinuxxyContentProvider";
        type Type = super::LinuxxyContentProvider;
        type ParentType = gdk::ContentProvider;
    }

    impl ObjectImpl for LinuxxyContentProvider {}

    impl ContentProviderImpl for LinuxxyContentProvider {
        fn formats(&self) -> gdk::ContentFormats {
            let offer = self.offer.borrow();
            let mime_types: Vec<&str> = offer.iter().map(|e| e.mime_type.as_str()).collect();
            gdk::ContentFormats::new(&mime_types)
        }

        fn write_mime_type_future(
            &self,
            mime_type: &str,
            stream: &gio::OutputStream,
            _io_priority: glib::Priority,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), glib::Error>> + 'static>>
        {
            let entry = self
                .offer
                .borrow()
                .iter()
                .find(|e| e.mime_type == mime_type)
                .cloned();
            let item_id = *self.item_id.borrow();
            let reader = self.reader.borrow().clone();
            let hashes = self.hashes.borrow().clone();
            let stream = stream.clone();
            let mime_str = mime_type.to_string();

            Box::pin(async move {
                let Some(entry) = entry else {
                    return Err(glib::Error::new(
                        gio::IOErrorEnum::NotFound,
                        &format!("mime type {mime_str} not supported"),
                    ));
                };

                let bytes = match entry.source {
                    OfferSource::Derived(bytes) => bytes,
                    OfferSource::Marker => Vec::new(),
                    OfferSource::Stored {
                        mime_type: stored_mime,
                    } => {
                        let (Some(id), Some(reader)) = (item_id, reader) else {
                            return Err(glib::Error::new(
                                gio::IOErrorEnum::Failed,
                                "no reader or item id for stored content",
                            ));
                        };
                        read_stored(&reader, id, hashes.get(&stored_mime), &stored_mime).await?
                    }
                    OfferSource::GnomeCopiedFilesFrom {
                        mime_type: stored_mime,
                    } => {
                        let (Some(id), Some(reader)) = (item_id, reader) else {
                            return Err(glib::Error::new(
                                gio::IOErrorEnum::Failed,
                                "no reader or item id for gnome copied files",
                            ));
                        };
                        let raw = read_stored(&reader, id, hashes.get(&stored_mime), &stored_mime)
                            .await?;
                        linuxxy_core::select::gnome_copied_files(&raw)
                    }
                };

                // Asynchronous: a paste target that reads slowly must not stall the GTK loop
                // (TASK-2.3.3-R2).
                stream
                    .write_all_future(bytes, glib::Priority::DEFAULT)
                    .await
                    .map_err(|(_, err)| err)
                    .and_then(|(_, _, partial)| partial.map_or(Ok(()), Err))
            })
        }
    }
}

/// By hash when known: the recapture of a write-back merges the item into a new id (§5.2).
async fn read_stored(
    reader: &StoreReaderHandle,
    id: i64,
    hash: Option<&[u8; 32]>,
    mime_type: &str,
) -> Result<Vec<u8>, glib::Error> {
    let result = match hash {
        Some(hash) => reader.read_content_by_hash(*hash, mime_type).await,
        None => reader.read_content(id, mime_type).await,
    };
    result.map_err(|_e| glib::Error::new(gio::IOErrorEnum::Failed, "item unavailable"))
}

glib::wrapper! {
    pub struct LinuxxyContentProvider(ObjectSubclass<imp::LinuxxyContentProvider>)
        @extends gdk::ContentProvider;
}

impl LinuxxyContentProvider {
    pub fn new(
        offer: Vec<OfferEntry>,
        item_id: Option<i64>,
        reader: Option<StoreReaderHandle>,
    ) -> Self {
        let obj: Self = glib::Object::builder().build();
        let imp = obj.imp();
        *imp.offer.borrow_mut() = offer;
        *imp.item_id.borrow_mut() = item_id;
        *imp.reader.borrow_mut() = reader;
        obj
    }

    pub fn with_hashes(self, hashes: std::collections::HashMap<String, [u8; 32]>) -> Self {
        *self.imp().hashes.borrow_mut() = hashes;
        self
    }

    pub fn for_query(query: &str) -> Self {
        let mut offer: Vec<OfferEntry> = Vec::new();
        let query_bytes = query.as_bytes().to_vec();
        for alias in TEXT_PLAIN_NAMES {
            offer.push(OfferEntry {
                mime_type: alias.to_string(),
                source: OfferSource::Derived(query_bytes.clone()),
            });
        }
        offer.push(OfferEntry {
            mime_type: LINUXXY_MARKER.to_string(),
            source: OfferSource::Marker,
        });
        Self::new(offer, None, None)
    }
}

/// Sends the "Copied — press Ctrl+V to paste" desktop notification on paste failure.
pub fn send_paste_failed_notification(app: &adw::Application) {
    let notification = gio::Notification::new(&gettext("Copied — press Ctrl+V to paste"));
    app.send_notification(Some("paste-failed"), &notification);
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    struct TestRow {
        id: i64,
        is_pinned: bool,
    }

    impl RowSummaryView for TestRow {
        fn is_pinned(&self) -> bool {
            self.is_pinned
        }
        fn id(&self) -> i64 {
            self.id
        }
    }

    #[test]
    fn test_selection_decision_20_cells() {
        let rows = vec![
            TestRow {
                id: 101,
                is_pinned: true,
            },
            TestRow {
                id: 102,
                is_pinned: false,
            },
        ];

        let combos = [
            // (ctrl, alt, shift)
            (false, false, false),
            (true, false, false),
            (false, true, false),
            (false, true, true),
            (true, false, true),
        ];

        let settings_combos = [
            // (paste_by_default, remove_formatting_by_default)
            (false, false),
            (false, true),
            (true, false),
            (true, true),
        ];

        let mut count = 0;
        for &(ctrl, alt, shift) in &combos {
            for &(pbd, rfd) in &settings_combos {
                let mods = Modifiers { ctrl, alt, shift };
                let expected_action = action_for(mods, pbd, rfd);

                // Resolving pinned target
                let decision_pinned =
                    decide_selection(SelectionTarget::Pin(0), &rows, "", mods, pbd, rfd);
                assert_eq!(
                    decision_pinned,
                    SelectionDecision::Item {
                        id: 101,
                        action: expected_action,
                    }
                );

                // Resolving history target
                let decision_history =
                    decide_selection(SelectionTarget::History(0), &rows, "", mods, pbd, rfd);
                assert_eq!(
                    decision_history,
                    SelectionDecision::Item {
                        id: 102,
                        action: expected_action,
                    }
                );

                count += 1;
            }
        }
        assert_eq!(count, 20);
    }

    #[test]
    fn test_selection_decision_empty_selection_non_empty_query() {
        let rows = vec![TestRow {
            id: 101,
            is_pinned: false,
        }];

        let decision = decide_selection(
            SelectionTarget::None,
            &rows,
            "search query",
            Modifiers::default(),
            false,
            false,
        );
        assert_eq!(
            decision,
            SelectionDecision::CopyQuery {
                query: "search query".to_string()
            }
        );
    }

    #[test]
    fn test_selection_decision_empty_history_empty_query() {
        let rows: Vec<TestRow> = vec![];
        let decision = decide_selection(
            SelectionTarget::None,
            &rows,
            "",
            Modifiers::default(),
            false,
            false,
        );
        assert_eq!(decision, SelectionDecision::None);

        let provider = LinuxxyContentProvider::for_query("search query");
        let offer = provider.imp().offer.borrow();
        assert!(offer.iter().any(|e| e.mime_type == "application/x-linuxxy"));
        assert!(
            offer
                .iter()
                .any(|e| e.mime_type == "text/plain;charset=utf-8")
        );
    }

    #[test]
    fn test_decide_paste_delivery_outcomes() {
        // Focused -> NotifyFailed
        assert_eq!(
            decide_paste_delivery(Some(PasteOutcome::Focused), true),
            PasteDelivery::NotifyFailed
        );
        // Timeout -> NotifyFailed
        assert_eq!(
            decide_paste_delivery(Some(PasteOutcome::Timeout), true),
            PasteDelivery::NotifyFailed
        );
        // NoTarget -> NotifyFailed
        assert_eq!(
            decide_paste_delivery(Some(PasteOutcome::NoTarget), true),
            PasteDelivery::NotifyFailed
        );
        // Failed -> NotifyFailed
        assert_eq!(
            decide_paste_delivery(Some(PasteOutcome::Failed), true),
            PasteDelivery::NotifyFailed
        );
        // Missing backend (None) -> NotifyFailed
        assert_eq!(
            decide_paste_delivery(None, true),
            PasteDelivery::NotifyFailed
        );
        // Token 0 (has_token = false) -> NotifyFailed
        assert_eq!(
            decide_paste_delivery(Some(PasteOutcome::Pasted), false),
            PasteDelivery::NotifyFailed
        );

        // Pasted with token -> Delivered
        assert_eq!(
            decide_paste_delivery(Some(PasteOutcome::Pasted), true),
            PasteDelivery::Delivered
        );
    }

    #[test]
    fn test_content_provider_suite() {
        use linuxxy_core::select::write_back_offer;
        use linuxxy_core::store::{StoredContent, StoredItem};

        // 1. Formats and order
        let item = StoredItem {
            id: 42,
            application: None,
            first_copied_at: 1_000,
            last_copied_at: 1_000,
            number_of_copies: 1,
            pin: None,
            title: "sample".to_string(),
            title_is_alias: false,
            contents: vec![
                StoredContent {
                    mime_type: "text/plain;charset=utf-8".to_string(),
                    hash: [0u8; 32],
                    size: 5,
                    value: Some(b"hello".to_vec()),
                },
                StoredContent {
                    mime_type: "text/html".to_string(),
                    hash: [0u8; 32],
                    size: 12,
                    value: Some(b"<b>hello</b>".to_vec()),
                },
            ],
        };
        let offer = write_back_offer(&item, false);
        let provider = LinuxxyContentProvider::new(offer.clone(), Some(42), None);
        let formats = provider.formats();
        let mime_types = formats.mime_types();
        let expected_mimes: Vec<&str> = offer.iter().map(|e| e.mime_type.as_str()).collect();
        assert_eq!(mime_types, expected_mimes);

        // 2. Zero reads before request
        let (reader_tx, reader_rx) = async_channel::unbounded();
        let reader = StoreReaderHandle::new_mock(reader_tx);
        let offer2 = vec![OfferEntry {
            mime_type: "text/plain".to_string(),
            source: OfferSource::Stored {
                mime_type: "text/plain".to_string(),
            },
        }];
        let _provider2 = LinuxxyContentProvider::new(offer2, Some(42), Some(reader));
        // Let anything the provider might have scheduled run before checking.
        let ctx = glib::MainContext::default();
        for _ in 0..50 {
            ctx.iteration(false);
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert!(
            reader_rx.is_empty(),
            "provider must not read before a request"
        );

        // 3. Write sources (Stored, Derived, GnomeCopiedFilesFrom, Marker)
        let (reader_tx3, reader_rx3) = async_channel::unbounded();
        let reader3 = StoreReaderHandle::new_mock(reader_tx3);

        let offer3 = vec![
            OfferEntry {
                mime_type: "text/plain".to_string(),
                source: OfferSource::Stored {
                    mime_type: "text/plain".to_string(),
                },
            },
            OfferEntry {
                mime_type: "text/plain;charset=utf-8".to_string(),
                source: OfferSource::Derived(b"derived-utf8".to_vec()),
            },
            OfferEntry {
                mime_type: "x-special/gnome-copied-files".to_string(),
                source: OfferSource::GnomeCopiedFilesFrom {
                    mime_type: "text/uri-list".to_string(),
                },
            },
            OfferEntry {
                mime_type: LINUXXY_MARKER.to_string(),
                source: OfferSource::Marker,
            },
        ];

        let provider3 = LinuxxyContentProvider::new(offer3, Some(10), Some(reader3));

        let responder_thread = std::thread::spawn(move || {
            for _ in 0..2 {
                if let Ok(linuxxy_desktop::store_worker::ReaderRequest::ReadContent {
                    id,
                    mime_type,
                    reply,
                }) = reader_rx3.recv_blocking()
                {
                    assert_eq!(id, 10);
                    if mime_type == "text/plain" {
                        let _ = reply.send_blocking(Ok(b"stored-plain-content".to_vec()));
                    } else if mime_type == "text/uri-list" {
                        let _ = reply.send_blocking(Ok(b"file:///home/user/file.txt\r\n".to_vec()));
                    } else {
                        let _ = reply.send_blocking(Err(linuxxy_core::store::StoreError::Io {
                            path: std::path::PathBuf::from("store"),
                            source: std::io::Error::new(std::io::ErrorKind::NotFound, "not found"),
                        }));
                    }
                }
            }
        });

        let main_context = glib::MainContext::default();
        main_context.block_on(async {
            // Stored
            let stream = gio::MemoryOutputStream::new_resizable();
            let res = provider3
                .write_mime_type_future("text/plain", &stream, glib::Priority::default())
                .await;
            assert!(res.is_ok());
            stream.close(gio::Cancellable::NONE).unwrap();
            let bytes = stream.steal_as_bytes();
            assert_eq!(bytes.as_ref(), b"stored-plain-content");

            // Derived
            let stream_derived = gio::MemoryOutputStream::new_resizable();
            let res_derived = provider3
                .write_mime_type_future(
                    "text/plain;charset=utf-8",
                    &stream_derived,
                    glib::Priority::default(),
                )
                .await;
            assert!(res_derived.is_ok());
            stream_derived.close(gio::Cancellable::NONE).unwrap();
            assert_eq!(stream_derived.steal_as_bytes().as_ref(), b"derived-utf8");

            // GnomeCopiedFilesFrom
            let stream_files = gio::MemoryOutputStream::new_resizable();
            let res_files = provider3
                .write_mime_type_future(
                    "x-special/gnome-copied-files",
                    &stream_files,
                    glib::Priority::default(),
                )
                .await;
            assert!(res_files.is_ok());
            stream_files.close(gio::Cancellable::NONE).unwrap();
            assert_eq!(
                stream_files.steal_as_bytes().as_ref(),
                b"copy\nfile:///home/user/file.txt"
            );

            // Marker
            let stream_marker = gio::MemoryOutputStream::new_resizable();
            let res_marker = provider3
                .write_mime_type_future(LINUXXY_MARKER, &stream_marker, glib::Priority::default())
                .await;
            assert!(res_marker.is_ok());
            stream_marker.close(gio::Cancellable::NONE).unwrap();
            assert_eq!(stream_marker.steal_as_bytes().as_ref(), b"");
        });
        if let Err(panic) = responder_thread.join() {
            std::panic::resume_unwind(panic);
        }

        // 3b. A file item whose uri-list is a blob (value not loaded): the offer derives
        // x-special/gnome-copied-files on request.
        let file_item = StoredItem {
            id: 11,
            application: None,
            first_copied_at: 1_000,
            last_copied_at: 1_000,
            number_of_copies: 1,
            pin: None,
            title: "file.txt".to_string(),
            title_is_alias: false,
            contents: vec![StoredContent {
                mime_type: "text/uri-list".to_string(),
                hash: [1u8; 32],
                size: 300_000,
                value: None,
            }],
        };
        let file_offer = write_back_offer(&file_item, false);
        assert!(
            file_offer
                .iter()
                .any(|e| e.mime_type == "x-special/gnome-copied-files"
                    && matches!(e.source, OfferSource::GnomeCopiedFilesFrom { .. }))
        );
        let (reader_tx5, reader_rx5) = async_channel::unbounded();
        let provider5 = LinuxxyContentProvider::new(
            file_offer,
            Some(11),
            Some(StoreReaderHandle::new_mock(reader_tx5)),
        );
        let responder_thread5 = std::thread::spawn(move || {
            if let Ok(linuxxy_desktop::store_worker::ReaderRequest::ReadContent {
                id,
                mime_type,
                reply,
            }) = reader_rx5.recv_blocking()
            {
                assert_eq!((id, mime_type.as_str()), (11, "text/uri-list"));
                let _ = reply.send_blocking(Ok(b"file:///tmp/a.txt\r\nfile:///tmp/b.txt".to_vec()));
            }
        });
        main_context.block_on(async {
            let stream = gio::MemoryOutputStream::new_resizable();
            provider5
                .write_mime_type_future(
                    "x-special/gnome-copied-files",
                    &stream,
                    glib::Priority::default(),
                )
                .await
                .unwrap_or_else(|err| panic!("derived from the blob uri-list: {err}"));
            stream.close(gio::Cancellable::NONE).unwrap();
            assert_eq!(
                stream.steal_as_bytes().as_ref(),
                b"copy\nfile:///tmp/a.txt\nfile:///tmp/b.txt"
            );
        });
        if let Err(panic) = responder_thread5.join() {
            std::panic::resume_unwind(panic);
        }

        // 4. Vanished item error
        let (reader_tx4, reader_rx4) = async_channel::unbounded();
        let reader4 = StoreReaderHandle::new_mock(reader_tx4);
        let offer4 = vec![OfferEntry {
            mime_type: "text/plain".to_string(),
            source: OfferSource::Stored {
                mime_type: "text/plain".to_string(),
            },
        }];
        let provider4 = LinuxxyContentProvider::new(offer4, Some(999), Some(reader4));

        let responder_thread4 = std::thread::spawn(move || {
            if let Ok(linuxxy_desktop::store_worker::ReaderRequest::ReadContent { reply, .. }) =
                reader_rx4.recv_blocking()
            {
                let _ = reply.send_blocking(Err(linuxxy_core::store::StoreError::Io {
                    path: std::path::PathBuf::from("store"),
                    source: std::io::Error::new(std::io::ErrorKind::NotFound, "vanished item"),
                }));
            }
        });

        main_context.block_on(async {
            let stream = gio::MemoryOutputStream::new_resizable();
            let res = provider4
                .write_mime_type_future("text/plain", &stream, glib::Priority::default())
                .await;
            assert!(res.is_err());
            let err = res.unwrap_err();
            assert_eq!(err.message(), "item unavailable");
        });
        if let Err(panic) = responder_thread4.join() {
            std::panic::resume_unwind(panic);
        }
    }

    #[test]
    fn test_write_back_keeps_the_main_context_dispatching_while_the_target_reads_slowly() {
        use std::io::Read;
        use std::os::fd::OwnedFd;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        // 4 MiB through a socket pair: far more than the kernel buffer, so a synchronous write
        // would block the GTK loop until the reader drains it (TASK-2.3.3-R2).
        let payload = vec![b'x'; 4 * 1024 * 1024];
        let offer = vec![OfferEntry {
            mime_type: "text/plain".to_string(),
            source: OfferSource::Derived(payload.clone()),
        }];
        let provider = LinuxxyContentProvider::new(offer, Some(1), None);

        let (writer, mut reader) = std::os::unix::net::UnixStream::pair().unwrap();
        // GDK hands the provider a non-blocking fd for a Wayland paste request.
        writer.set_nonblocking(true).unwrap();
        let stream = gio::UnixOutputStream::take_fd(OwnedFd::from(writer));

        let idle_ran = Arc::new(AtomicBool::new(false));
        let reader_may_start = Arc::new(AtomicBool::new(false));
        let reader_gate = reader_may_start.clone();
        let reader_thread = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while !reader_gate.load(Ordering::SeqCst) && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            let mut received = Vec::new();
            reader.read_to_end(&mut received).unwrap();
            received.len()
        });

        let ctx = glib::MainContext::default();
        let flag = idle_ran.clone();
        let gate = reader_may_start.clone();
        ctx.block_on(async {
            let write = provider.write_mime_type_future(
                "text/plain",
                stream.upcast_ref::<gio::OutputStream>(),
                glib::Priority::default(),
            );
            glib::idle_add_local_once(move || {
                // Runs only if the write yielded to the loop instead of blocking it.
                flag.store(true, Ordering::SeqCst);
                gate.store(true, Ordering::SeqCst);
            });
            write.await.unwrap();
        });
        stream.close(gio::Cancellable::NONE).unwrap();
        assert!(
            idle_ran.load(Ordering::SeqCst),
            "the main context dispatched during the write"
        );
        match reader_thread.join() {
            Ok(len) => assert_eq!(len, payload.len()),
            Err(panic) => std::panic::resume_unwind(panic),
        }
    }
}
