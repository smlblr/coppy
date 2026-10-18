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
            io_priority: glib::Priority,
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
                        reader.read_content(id, &stored_mime).await.map_err(|e| {
                            glib::Error::new(gio::IOErrorEnum::Failed, &e.to_string())
                        })?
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
                        let raw = reader.read_content(id, &stored_mime).await.map_err(|e| {
                            glib::Error::new(gio::IOErrorEnum::Failed, &e.to_string())
                        })?;
                        linuxxy_core::select::gnome_copied_files(&raw)
                    }
                };

                match stream.write_all_future(bytes, io_priority).await {
                    Ok((_, _, None)) => Ok(()),
                    Ok((_, _, Some(err))) => Err(err),
                    Err((_, err)) => Err(err),
                }
            })
        }
    }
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
        let rows = vec![TestRow {
            id: 101,
            is_pinned: false,
        }];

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
                let decision =
                    decide_selection(SelectionTarget::History(0), &rows, "", mods, pbd, rfd);
                let expected_action = action_for(mods, pbd, rfd);
                assert_eq!(
                    decision,
                    SelectionDecision::Item {
                        id: 101,
                        action: expected_action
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
}
