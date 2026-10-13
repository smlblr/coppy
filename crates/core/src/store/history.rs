//! `History`: Maccy's `add` — supersede search, merge, trim, insert — plus the start-up trim and
//! pin-order repair (TASK-1.1.3; PROJECT-PLAN §5.2, §5.4, §5.5).

use std::path::Path;

use rusqlite::OptionalExtension;

use super::{DB_FILENAME, Store, StoreError, StoredItem, items};
use crate::clock::Clock;
use crate::content::{NewItem, TRANSIENT};
use crate::order::{self, OrderKey, PinTo, SortBy};

/// The settings `History` runs on — a snapshot, never GSettings (MILESTONE-1-PLAN §4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistorySettings {
    /// `history-size`, 1–999 (PROJECT-PLAN §4.4); pins are exempt and uncounted (§5.4).
    pub history_size: u16,
    pub sort_by: SortBy,
    pub pin_to: PinTo,
}

/// What `add` produced: whether it merged into an existing row and the id it created. Replaces
/// §5.2's `notify` — the app decides about notifications in M3.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AddOutcome {
    pub merged: bool,
    pub id: i64,
}

/// Maccy's history operations over an open store.
pub struct History {
    store: Store,
    /// Items arrive with their timestamps (§5.2: "last_copied_at stays the new item's now"), so
    /// nothing here needs the wall clock yet; TASK-1.1.4 dates the set-aside file with it.
    #[expect(dead_code, reason = "read by TASK-1.1.4's open_or_recover")]
    clock: Box<dyn Clock>,
    settings: HistorySettings,
}

impl History {
    /// Opens the store, then runs the start-up half of §5.4/§5.5 in order: pin-order repair,
    /// trim to `history_size` (no `- 1` — nothing is being inserted), orphan cleanup
    /// (TASK-1.1.3).
    pub fn open(
        dir: &Path,
        clock: impl Clock + 'static,
        settings: HistorySettings,
    ) -> Result<Self, StoreError> {
        let mut history = Self {
            store: Store::open_in(dir)?,
            clock: Box::new(clock),
            settings,
        };
        history.repair_pin_order()?;
        let cap = history.settings.history_size;
        history.limit_unpinned(cap)?;
        history.store.remove_orphans()?;
        Ok(history)
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    /// §5.2's `add` in one `IMMEDIATE` transaction: supersede search (pinned first regardless of
    /// `pin-to`) → merge as delete + row copy → trim the unpinned tail → insert. Blobs the merge
    /// or the trim discarded are swept after the commit, never inside it.
    pub fn add(&mut self, mut new: NewItem) -> Result<AddOutcome, StoreError> {
        debug_assert!(
            new.contents
                .iter()
                .any(|content| !TRANSIENT.contains(&content.mime_type.as_str())),
            "an item of transient types only cannot be matched by a superset check (TASK-1.1.1)"
        );

        let old = self.find_superseding(&new)?;
        let old_id = old.as_ref().map(|item| item.id);
        let merged = old_id.is_some();
        if let Some(old) = old {
            new.first_copied_at = old.first_copied_at;
            new.pin = old.pin;
            new.number_of_copies += old.number_of_copies;
            new.title = old.title;
            new.title_is_alias = old.title_is_alias;
            new.application = old.application;
            // the old item's contents are re-created row for row by `insert_merged_item` (§5.2)
        }

        let cap = if new.pin.is_some() {
            self.settings.history_size
        } else {
            self.settings.history_size.saturating_sub(1)
        };
        let trimmed = self.unpinned_beyond(cap)?;

        // the new copy's blobs exist before the transaction; after a merge nothing references
        // them, and the post-commit sweep removes them (TASK-1.1.2, PHASE-1.1-PLAN §2)
        let prepared = items::prepare_contents(&self.store, &new.contents)?;

        let db_path = self.store.dir().join(DB_FILENAME);
        let transaction = items::begin_immediate(self.store.connection(), &db_path)?;
        // insert first, delete after: the merge's row copy reads the old contents rows, and the
        // old row's delete cascades them away (TASK-1.1.3)
        let id = match old_id {
            Some(old_id) => items::insert_merged_item(&transaction, &new, old_id, &db_path)?,
            None => items::insert_item_rows(&transaction, &new, &prepared, &db_path)?,
        };
        if let Some(old_id) = old_id {
            items::delete_items(&transaction, &db_path, &[old_id])?;
        }
        items::delete_items(&transaction, &db_path, &trimmed)?;
        transaction
            .commit()
            .map_err(|error| items::write_error(&db_path, error))?;

        if merged || !trimmed.is_empty() {
            self.store.remove_orphans()?;
        }
        Ok(AddOutcome { merged, id })
    }

    /// §5.2's supersede rule: every non-transient content of `new` has a content in the
    /// candidate with the same type and hash — a superset match. Candidates are narrowed through
    /// the `contents_hash` index on the first non-transient content and searched pinned-first
    /// regardless of `pin-to` (TASK-1.1.3).
    fn find_superseding(&self, new: &NewItem) -> Result<Option<StoredItem>, StoreError> {
        let wanted: Vec<(&str, [u8; 32])> = new
            .contents
            .iter()
            .filter(|content| !TRANSIENT.contains(&content.mime_type.as_str()))
            .map(|content| {
                (
                    content.mime_type.as_str(),
                    *blake3::hash(&content.bytes).as_bytes(),
                )
            })
            .collect();
        let Some((mime_type, hash)) = wanted.first() else {
            return Ok(None);
        };
        let candidates = items::items_with_content(self.store.connection(), mime_type, hash)?;
        if candidates.is_empty() {
            return Ok(None);
        }
        let keys: Vec<OrderKey> = candidates.iter().map(order_key).collect();
        let pinned_first = order::display_order(
            &keys,
            &self.read_pin_order()?,
            self.settings.sort_by,
            PinTo::Top,
        );
        for id in pinned_first {
            let Some(candidate) = candidates.iter().find(|item| item.id == id) else {
                continue;
            };
            let superset = wanted.iter().all(|(mime_type, hash)| {
                candidate
                    .contents
                    .iter()
                    .any(|content| content.mime_type == *mime_type && content.hash == *hash)
            });
            if superset {
                return Ok(Some(candidate.clone()));
            }
        }
        Ok(None)
    }

    /// The unpinned ids beyond the first `cap` in the current sort order — the tail §5.2's trim
    /// deletes; pins neither count nor go (TASK-1.1.3, §5.4).
    fn unpinned_beyond(&self, cap: u16) -> Result<Vec<i64>, StoreError> {
        let pin_order = self.read_pin_order()?;
        let keys = items::order_keys(self.store.connection())?;
        // PinTo::Top keeps the unpinned segment in its sorted order; the filter drops the pinned
        // ids without disturbing it.
        let ordered = order::display_order(&keys, &pin_order, self.settings.sort_by, PinTo::Top);
        Ok(ordered
            .into_iter()
            .filter(|id| keys.iter().any(|key| key.id == *id && key.pin.is_none()))
            .skip(usize::from(cap))
            .collect())
    }

    /// Deletes the unpinned tail beyond `cap` — the start-up trim (§5.4). Returns how many went.
    fn limit_unpinned(&mut self, cap: u16) -> Result<usize, StoreError> {
        let doomed = self.unpinned_beyond(cap)?;
        if !doomed.is_empty() {
            let db_path = self.store.dir().join(DB_FILENAME);
            items::delete_items(self.store.connection(), &db_path, &doomed)?;
        }
        Ok(doomed.len())
    }

    /// §5.5's start-up half: drop letters no item holds, duplicates and `""`; append held
    /// letters that are missing, in id order; write back only when something changed.
    fn repair_pin_order(&mut self) -> Result<(), StoreError> {
        let stored = self.read_pin_order()?;
        let held = items::pinned_letters(self.store.connection())?;
        let repaired = order::repair_pin_order(&stored, &held);
        if repaired != stored {
            self.write_pin_order(&repaired)?;
        }
        Ok(())
    }

    fn read_pin_order(&self) -> Result<Vec<String>, StoreError> {
        let value: Option<String> = self
            .store
            .connection()
            .query_row(
                "SELECT value FROM meta WHERE key = 'pin_order'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        let Some(value) = value else {
            return Ok(Vec::new());
        };
        match serde_json::from_str::<Vec<String>>(&value) {
            Ok(letters) => Ok(letters),
            Err(_) => {
                // Malformed is repaired, never fatal — and never logged with its value (§16.5).
                tracing::warn!("pin_order is not a JSON array of letters; repairing it");
                Ok(Vec::new())
            }
        }
    }

    fn write_pin_order(&self, letters: &[String]) -> Result<(), StoreError> {
        let db_path = self.store.dir().join(DB_FILENAME);
        let value = serde_json::to_string(letters).map_err(|_| StoreError::Write {
            path: db_path.clone(),
            source: std::io::Error::other("pin order does not serialise"),
        })?;
        self.store
            .connection()
            .execute(
                "INSERT INTO meta (key, value) VALUES ('pin_order', ?1)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                [value],
            )
            .map_err(|error| items::write_error(&db_path, error))?;
        Ok(())
    }
}

fn order_key(item: &StoredItem) -> OrderKey {
    OrderKey {
        id: item.id,
        pin: item.pin.clone(),
        first_copied_at: item.first_copied_at,
        last_copied_at: item.last_copied_at,
        number_of_copies: item.number_of_copies,
    }
}
