//! `History`: Maccy's `add` — supersede search, merge, trim, insert — plus the start-up trim and
//! pin-order repair (TASK-1.1.3; PROJECT-PLAN §5.2, §5.4, §5.5).

use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::OptionalExtension;
use rusqlite::params;

use super::{DB_FILENAME, Store, StoreError, StoredItem, is_set_aside_name, items};
use crate::clock::Clock;
use crate::content::{Content, NewItem, TRANSIENT};
use crate::order::{self, OrderKey, PinTo, SortBy};
use crate::title;

/// Hard ceiling (4 GiB) on the total stored payload bytes across all items (§4.4, §5.4, §5.13
/// D22, C-017; TASK-2.1.5).
pub const STORE_BYTES_CEILING: u64 = 4 * 1024 * 1024 * 1024;

/// The settings `History` runs on — a snapshot, never GSettings (MILESTONE-1-PLAN §4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistorySettings {
    /// `history-size`, 1–999 (PROJECT-PLAN §4.4); pins are exempt and uncounted (§5.4).
    pub history_size: u16,
    /// `history-max-megabytes * 1_048_576`, clamped to [`STORE_BYTES_CEILING`] (§4.4, D22;
    /// TASK-2.1.5).
    pub max_bytes: u64,
    pub sort_by: SortBy,
    pub pin_to: PinTo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Checkpoint {
    Done,
    Busy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClearOutcome {
    pub checkpoint: Checkpoint,
}

/// What `add` produced: whether it merged into an existing row and the id it created. Replaces
/// §5.2's `notify` — the app decides about notifications in M3.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AddOutcome {
    pub merged: bool,
    pub id: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PinOutcome {
    Pinned(String),
    AlreadyPinned,
    NotFound,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ContentKinds {
    pub text: bool,
    pub rich_text: bool,
    pub image: bool,
    pub files: bool,
}

impl ContentKinds {
    fn record(&mut self, mime_type: &str) {
        if mime_type.starts_with("text/plain") {
            self.text = true;
        } else if mime_type == "text/html"
            || mime_type == "text/rtf"
            || mime_type == "application/rtf"
        {
            self.rich_text = true;
        } else if mime_type.starts_with("image/") {
            self.image = true;
        } else if mime_type == crate::content::URI_LIST {
            self.files = true;
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct Summary {
    pub id: i64,
    pub title: String,
    pub pin: Option<String>,
    pub application: Option<String>,
    pub first_copied_at: i64,
    pub last_copied_at: i64,
    pub number_of_copies: i64,
    pub kinds: ContentKinds,
    /// §5.3-A: the title is recognised text (state `1`) — the preview's *Copy text* shows then.
    pub ocr_text: bool,
}

// §16.5: no log or panic message may carry clipboard contents (TASK-2.1.3).
impl std::fmt::Debug for Summary {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Summary")
            .field("id", &self.id)
            .field("title", &crate::content::redacted_title(&self.title))
            .field("pin", &self.pin)
            .field("application", &self.application)
            .field("first_copied_at", &self.first_copied_at)
            .field("last_copied_at", &self.last_copied_at)
            .field("number_of_copies", &self.number_of_copies)
            .field("kinds", &self.kinds)
            .finish()
    }
}

#[derive(Default, Clone, PartialEq, Eq)]
pub struct Edit {
    pub alias: Option<String>,
    pub letter: Option<String>,
    pub content: Option<String>,
}

// §16.5: logs and panics must not carry clipboard contents or titles (TASK-2.1.4).
impl std::fmt::Debug for Edit {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Edit")
            .field("alias_len", &self.alias.as_ref().map(String::len))
            .field("letter_len", &self.letter.as_ref().map(String::len))
            .field("content_len", &self.content.as_ref().map(String::len))
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    NotFound,
    ImageAlias,
    ImageContent,
    UnsupportedContent,
    ParagraphTooLong,
    Letter,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditOutcome {
    Saved,
    Refused(Reason),
}

/// The names one stored kind goes by: the RTF names are aliases of each other (§4.3), so a
/// write-back offering both comes back under the first and still matches an item stored under
/// the other (M2 milestone test review).
fn kind_names(mime_type: &str) -> Vec<&str> {
    if crate::content::RTF_NAMES.contains(&mime_type) {
        crate::content::RTF_NAMES.to_vec()
    } else {
        vec![mime_type]
    }
}

/// Maccy's history operations over an open store.
pub struct History {
    store: Store,
    settings: HistorySettings,
    pin_alphabet: Vec<char>,
    set_aside: Option<PathBuf>,
    trimmed: bool,
}

impl History {
    /// Opens the store — a corrupt database is set aside and a fresh one opens (§15 item 11) —
    /// then runs the start-up half of §5.4/§5.5 in order: pin-order repair, trim to
    /// `history_size` (no `- 1` — nothing is being inserted) and `max_bytes`, orphan cleanup
    /// (TASK-1.1.3, TASK-2.1.5).
    pub fn open(
        dir: &Path,
        clock: impl Clock,
        settings: HistorySettings,
    ) -> Result<Self, StoreError> {
        let (store, set_aside) = Store::open_or_recover(dir, &clock)?;
        let mut history = Self {
            store,
            settings,
            pin_alphabet: order::pin_alphabet(&order::DEFAULT_RESERVED_SHORTCUTS),
            set_aside,
            trimmed: false,
        };
        history.repair_pin_order()?;
        let cap = history.settings.history_size;
        let count_trimmed = history.limit_unpinned(cap)?;
        let byte_trimmed = history.limit_bytes()?;
        // `Store::open_in` already swept once (and skips a fresh database); sweep again only for
        // what the trim deleted (Phase-1.1 review).
        if count_trimmed > 0 || byte_trimmed > 0 {
            history.store.remove_orphans()?;
            history.trimmed = true;
        }
        Ok(history)
    }

    /// Whether a trim deleted items since the last call: their bytes stay in the WAL until a
    /// checkpoint, which the caller runs when no capture waits (C-099).
    pub fn take_trimmed(&mut self) -> bool {
        std::mem::take(&mut self.trimmed)
    }

    /// The file the previous database was set aside under, for M3's banner (§15 item 11).
    pub fn set_aside(&self) -> Option<&Path> {
        self.set_aside.as_deref()
    }

    /// Applies changed `history-size`, `max_bytes`, `sort-by` or `pin-to` from the next `add` on;
    /// §4.4: "lowering the value takes effect at the next add or start" (M1 milestone review).
    pub fn set_settings(&mut self, settings: HistorySettings) {
        self.settings = settings;
    }

    pub fn set_pin_alphabet(&mut self, alphabet: Vec<char>) {
        self.pin_alphabet = alphabet;
    }

    pub fn pin_alphabet(&self) -> &[char] {
        &self.pin_alphabet
    }

    pub fn pin_order(&self) -> Result<Vec<String>, StoreError> {
        self.read_pin_order()
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    /// **Clear**: deletes the unpinned items — pins and `pin_order` stay — then sweeps orphan
    /// blobs and checkpoints the WAL. Asking first and touching the system clipboard are the
    /// caller's job (TASK-1.1.4, TASK-2.1.5; §5.4).
    pub fn clear(&mut self) -> Result<ClearOutcome, StoreError> {
        let db_path = self.store.dir().join(DB_FILENAME);
        let transaction = items::begin_immediate(self.store.connection(), &db_path)?;
        items::delete_unpinned(&transaction, &db_path)?;
        transaction
            .commit()
            .map_err(|error| items::write_error(&db_path, error))?;
        // both run even if the sweep fails: the checkpoint is what keeps cleared pages out of
        // the WAL (Phase-1.1 review)
        let swept = self.store.remove_orphans();
        let checkpointed = self.checkpoint();
        swept?;
        Ok(ClearOutcome {
            checkpoint: checkpointed?,
        })
    }

    /// **Clear all**: deletes everything and empties the pin order in one transaction, then
    /// removes set-aside corrupt histories (C-010), sweeps orphan blobs and checkpoints the WAL
    /// (TASK-1.1.4, TASK-2.1.5, TASK-2.3.6; §5.4).
    pub fn clear_all(&mut self) -> Result<ClearOutcome, StoreError> {
        let db_path = self.store.dir().join(DB_FILENAME);
        let transaction = items::begin_immediate(self.store.connection(), &db_path)?;
        items::delete_all(&transaction, &db_path)?;
        write_pin_order(&transaction, &db_path, &[])?;
        transaction
            .commit()
            .map_err(|error| items::write_error(&db_path, error))?;

        let set_aside_res = Self::remove_set_aside_entries(self.store.dir());
        self.set_aside = None;

        // both run even if the sweep fails: the checkpoint is what keeps cleared pages out of
        // the WAL (Phase-1.1 review)
        let swept = self.store.remove_orphans();
        let checkpointed = self.checkpoint();

        set_aside_res?;
        swept?;
        Ok(ClearOutcome {
            checkpoint: checkpointed?,
        })
    }

    /// `PRAGMA wal_checkpoint(TRUNCATE)` (§11.3; §14 keeps the WAL ≤ 16 MB). Returns
    /// [`Checkpoint::Busy`] when an active reader snapshots the WAL so the caller can retry once
    /// the reader finishes (TASK-1.1.4, TASK-2.1.5).
    pub fn checkpoint(&self) -> Result<Checkpoint, StoreError> {
        // TRUNCATE waits on the busy handler while a reader holds a snapshot: with the store's
        // 5 s timeout a Clear stalled the writer for 5 s whenever the popup was reading. Busy is
        // reported and retried, so the checkpoint never waits (Phase-2.1 test review 7).
        let connection = self.store.connection();
        connection.busy_timeout(std::time::Duration::ZERO)?;
        let result: rusqlite::Result<(i64, i64, i64)> =
            connection.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            });
        connection.busy_timeout(super::BUSY_TIMEOUT)?;
        let (busy, _wal, _checkpointed) = result?;
        if busy != 0 {
            Ok(Checkpoint::Busy)
        } else {
            Ok(Checkpoint::Done)
        }
    }

    /// The banner's *Delete* (TASK-3.2.3, C-010): remove the set-aside database, its sidecars
    /// and `blobs.corrupt-*`, never following symlinks, then clear the remembered path.
    pub fn delete_set_aside(&mut self) -> Result<usize, StoreError> {
        let removed = Self::remove_set_aside_entries(self.store.dir())?;
        self.set_aside = None;
        Ok(removed)
    }

    /// Removes set-aside corrupt histories without following symlinks (C-010, TASK-2.3.6).
    fn remove_set_aside_entries(dir: &Path) -> Result<usize, StoreError> {
        let read_dir = match fs::read_dir(dir) {
            Ok(rd) => rd,
            Err(source) => {
                return Err(StoreError::Io {
                    path: dir.to_path_buf(),
                    source,
                });
            }
        };

        let mut count = 0;
        let mut first_err: Option<StoreError> = None;

        for entry_res in read_dir {
            let entry = match entry_res {
                Ok(e) => e,
                Err(source) => {
                    if first_err.is_none() {
                        first_err = Some(StoreError::Io {
                            path: dir.to_path_buf(),
                            source,
                        });
                    }
                    continue;
                }
            };

            let file_name = entry.file_name();
            let Some(name_str) = file_name.to_str() else {
                continue;
            };
            if !is_set_aside_name(name_str) {
                continue;
            }

            let path = entry.path();
            let metadata = match fs::symlink_metadata(&path) {
                Ok(m) => m,
                Err(source) => {
                    if first_err.is_none() {
                        first_err = Some(StoreError::Io {
                            path: path.clone(),
                            source,
                        });
                    }
                    continue;
                }
            };

            let remove_res = if metadata.file_type().is_symlink() {
                fs::remove_file(&path)
            } else if metadata.is_dir() {
                fs::remove_dir_all(&path)
            } else {
                fs::remove_file(&path)
            };

            match remove_res {
                Ok(()) => {
                    count += 1;
                }
                Err(source) => {
                    if first_err.is_none() {
                        first_err = Some(StoreError::Io {
                            path: path.clone(),
                            source,
                        });
                    }
                }
            }
        }

        tracing::info!(count, "removed set-aside entries");

        if let Some(err) = first_err {
            Err(err)
        } else {
            Ok(count)
        }
    }

    /// §5.2's `add` in one `IMMEDIATE` transaction: supersede search (pinned first regardless of
    /// `pin-to`) → merge as delete + row copy → trim the unpinned tail by count and byte budget
    /// → insert. Blobs the merge or the trim discarded are swept after the commit, never inside
    /// it.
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
        // the superseded row is deleted before the trim in §5.2, so it must not hold a place
        // under the cap (Phase-1.1 review)
        let trimmed = self.unpinned_beyond(cap, old_id)?;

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
        let byte_trimmed = self.trim_bytes(&transaction, &db_path, Some(id))?;
        transaction
            .commit()
            .map_err(|error| items::write_error(&db_path, error))?;

        self.trimmed |= !trimmed.is_empty() || byte_trimmed > 0;

        // the item is committed: a failed sweep only leaves orphans for the next start-up's
        // sweep, so it must not report the capture as failed (Phase-1.1 review)
        if merged || !trimmed.is_empty() || byte_trimmed > 0 {
            if let Err(error) = self.store.remove_orphans() {
                tracing::warn!(kind = error.kind(), "orphan blob sweep after add failed");
            }
        }
        Ok(AddOutcome { merged, id })
    }

    /// §5.3 rule 6: regenerates every non-image, non-alias title from the item's contents — a
    /// value over the inline threshold is read back from its blob — and writes only the titles
    /// that changed, all in one `IMMEDIATE` transaction: a crash mid-regeneration leaves the old
    /// titles, never a mix. Returns how many rows changed (§5.13 D18; TASK-1.2.2).
    /// §5.3-A's write: the alias guard lives in the `WHERE`, never in a read-then-write. A row
    /// that gained an alias meanwhile keeps its title and closes as `2`; a missing id answers
    /// `false` so the caller can re-resolve (a merge may have replaced it).
    pub fn set_ocr_title(&mut self, id: i64, text: Option<String>) -> Result<bool, StoreError> {
        let transaction = rusqlite::Transaction::new_unchecked(
            self.store.connection(),
            rusqlite::TransactionBehavior::Immediate,
        )?;
        let exists: bool = transaction.query_row(
            "SELECT EXISTS(SELECT 1 FROM items WHERE id = ?1)",
            [id],
            |row| row.get(0),
        )?;
        if !exists {
            return Ok(false);
        }
        match text {
            Some(title) => {
                let updated = transaction.execute(
                    "UPDATE items SET title = ?1, ocr_state = 1
                     WHERE id = ?2 AND ocr_state = 0 AND title_is_alias = 0",
                    params![title, id],
                )?;
                if updated == 0 {
                    transaction.execute(
                        "UPDATE items SET ocr_state = 2 WHERE id = ?1 AND ocr_state = 0 AND title_is_alias = 1",
                        [id],
                    )?;
                }
            }
            None => {
                transaction.execute(
                    "UPDATE items SET ocr_state = 2 WHERE id = ?1 AND ocr_state = 0",
                    [id],
                )?;
            }
        }
        transaction.commit()?;
        Ok(true)
    }

    pub fn regenerate_titles(&mut self, show_special_symbols: bool) -> Result<usize, StoreError> {
        let items = self.store.load_items(false)?;
        let mut updates: Vec<(i64, String)> = Vec::new();
        for item in &items {
            if item.title_is_alias
                || item
                    .contents
                    .iter()
                    .any(|content| content.mime_type.starts_with("image/"))
            {
                continue;
            }
            // rule 2 reads only these; side types and their blobs would be read for nothing
            let mut contents = Vec::with_capacity(item.contents.len());
            for content in item
                .contents
                .iter()
                .filter(|content| title::is_source_type(&content.mime_type))
            {
                let bytes = self.store.read_content(item.id, &content.mime_type)?;
                contents.push(Content {
                    mime_type: content.mime_type.clone(),
                    bytes,
                });
            }
            // image items are skipped above, so `generate` never uses the label here
            let title = title::generate(&contents, &item.title, show_special_symbols, "");
            if title != item.title {
                updates.push((item.id, title));
            }
        }
        if updates.is_empty() {
            return Ok(0);
        }
        let db_path = self.store.dir().join(DB_FILENAME);
        let transaction = items::begin_immediate(self.store.connection(), &db_path)?;
        for (id, title) in &updates {
            items::update_title(&transaction, &db_path, *id, title)?;
        }
        transaction
            .commit()
            .map_err(|error| items::write_error(&db_path, error))?;
        Ok(updates.len())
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
        let mut candidates = Vec::new();
        for name in kind_names(mime_type) {
            candidates.extend(items::items_with_content(
                self.store.connection(),
                name,
                hash,
            )?);
        }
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
                candidate.contents.iter().any(|content| {
                    kind_names(mime_type).contains(&content.mime_type.as_str())
                        && content.hash == *hash
                })
            });
            if superset {
                return Ok(Some(candidate.clone()));
            }
        }
        Ok(None)
    }

    /// The unpinned ids beyond the first `cap` in the current sort order — the tail §5.2's trim
    /// deletes; pins neither count nor go (TASK-1.1.3, §5.4).
    fn unpinned_beyond(&self, cap: u16, except: Option<i64>) -> Result<Vec<i64>, StoreError> {
        let mut keys = items::order_keys(self.store.connection())?;
        keys.retain(|key| key.pin.is_none() && Some(key.id) != except);
        let ordered = order::display_order(&keys, &[], self.settings.sort_by, PinTo::Top);
        Ok(ordered.into_iter().skip(usize::from(cap)).collect())
    }

    /// Deletes the unpinned tail beyond `cap` — the start-up trim (§5.4). Returns how many went.
    fn limit_unpinned(&mut self, cap: u16) -> Result<usize, StoreError> {
        let doomed = self.unpinned_beyond(cap, None)?;
        if !doomed.is_empty() {
            let db_path = self.store.dir().join(DB_FILENAME);
            items::delete_items(self.store.connection(), &db_path, &doomed)?;
        }
        Ok(doomed.len())
    }

    fn limit_bytes(&mut self) -> Result<usize, StoreError> {
        let db_path = self.store.dir().join(DB_FILENAME);
        self.trim_bytes(self.store.connection(), &db_path, None)
    }

    /// Enforces `max_bytes.min(STORE_BYTES_CEILING)` by deleting the oldest unpinned items in the
    /// current sort order (`except` protects the item just inserted/merged in `add`). Pinned items
    /// count toward `total_bytes` but are never deleted (§5.4, D22; TASK-2.1.5).
    fn trim_bytes(
        &self,
        connection: &rusqlite::Connection,
        db_path: &Path,
        except: Option<i64>,
    ) -> Result<usize, StoreError> {
        let budget = self.settings.max_bytes.min(STORE_BYTES_CEILING);
        let mut total = items::total_bytes(connection)?;
        if total <= budget {
            return Ok(0);
        }
        let mut keys = items::order_keys(connection)?;
        keys.retain(|key| key.pin.is_none() && Some(key.id) != except);
        let ordered = order::display_order(&keys, &[], self.settings.sort_by, PinTo::Top);
        let sizes = items::unpinned_item_sizes(connection)?;
        let mut doomed = Vec::new();
        for id in ordered.into_iter().rev() {
            if total <= budget {
                break;
            }
            let item_bytes = sizes.get(&id).copied().unwrap_or(0);
            doomed.push(id);
            total = total.saturating_sub(item_bytes);
        }
        if !doomed.is_empty() {
            items::delete_items(connection, db_path, &doomed)?;
        }
        if total > budget {
            tracing::warn!(
                total_bytes = total,
                budget_bytes = budget,
                "history exceeds byte budget after trimming all eligible unpinned items"
            );
        }
        Ok(doomed.len())
    }

    pub fn pin(
        &mut self,
        id: i64,
        pick: &mut dyn FnMut(usize) -> usize,
    ) -> Result<PinOutcome, StoreError> {
        let db_path = self.store.dir().join(DB_FILENAME);
        let transaction = items::begin_immediate(self.store.connection(), &db_path)?;
        match items::pin_of(&transaction, id)? {
            None => return Ok(PinOutcome::NotFound),
            Some(Some(_)) => return Ok(PinOutcome::AlreadyPinned),
            Some(None) => {}
        }
        let held: Vec<String> = items::pinned_letters(&transaction)?
            .into_iter()
            .map(|(_, p)| p)
            .collect();
        let free = order::free_letters(&self.pin_alphabet, &held);
        let chosen = if free.is_empty() {
            String::new()
        } else {
            let idx = pick(free.len());
            free[idx % free.len()].to_string()
        };
        items::update_pin(&transaction, &db_path, id, Some(&chosen))?;
        let stored_order = read_pin_order_conn(&transaction)?;
        let next_order = order::PinOrder::append(&stored_order, &chosen);
        if next_order != stored_order {
            write_pin_order(&transaction, &db_path, &next_order)?;
        }
        transaction
            .commit()
            .map_err(|error| items::write_error(&db_path, error))?;
        Ok(PinOutcome::Pinned(chosen))
    }

    /// Unpins `id` and drops its letter from `pin_order` only when no other pinned item still
    /// holds it. Does not trim: Maccy trims only on `add` and at start-up (§5.4; TASK-2.1.3).
    pub fn unpin(&mut self, id: i64) -> Result<bool, StoreError> {
        let db_path = self.store.dir().join(DB_FILENAME);
        let transaction = items::begin_immediate(self.store.connection(), &db_path)?;
        let Some(Some(old_letter)) = items::pin_of(&transaction, id)? else {
            return Ok(false);
        };
        items::update_pin(&transaction, &db_path, id, None)?;
        let still_held: Vec<String> = items::pinned_letters(&transaction)?
            .into_iter()
            .map(|(_, p)| p)
            .collect();
        let stored_order = read_pin_order_conn(&transaction)?;
        let next_order = order::PinOrder::remove_if_unheld(&stored_order, &old_letter, &still_held);
        if next_order != stored_order {
            write_pin_order(&transaction, &db_path, &next_order)?;
        }
        transaction
            .commit()
            .map_err(|error| items::write_error(&db_path, error))?;
        Ok(true)
    }

    pub fn delete(&mut self, id: i64) -> Result<bool, StoreError> {
        let db_path = self.store.dir().join(DB_FILENAME);
        let transaction = items::begin_immediate(self.store.connection(), &db_path)?;
        let Some(old_pin) = items::pin_of(&transaction, id)? else {
            return Ok(false);
        };
        items::delete_items(&transaction, &db_path, &[id])?;
        if let Some(old_letter) = old_pin {
            let still_held: Vec<String> = items::pinned_letters(&transaction)?
                .into_iter()
                .map(|(_, p)| p)
                .collect();
            let stored_order = read_pin_order_conn(&transaction)?;
            let next_order =
                order::PinOrder::remove_if_unheld(&stored_order, &old_letter, &still_held);
            if next_order != stored_order {
                write_pin_order(&transaction, &db_path, &next_order)?;
            }
        }
        transaction
            .commit()
            .map_err(|error| items::write_error(&db_path, error))?;
        self.store.remove_orphans()?;
        Ok(true)
    }

    pub fn move_pin(&mut self, from: usize, to: usize) -> Result<bool, StoreError> {
        let db_path = self.store.dir().join(DB_FILENAME);
        let transaction = items::begin_immediate(self.store.connection(), &db_path)?;
        let keys = items::order_keys(&transaction)?;
        let stored_order = read_pin_order_conn(&transaction)?;
        let mut pinned_ids = order::order_pins(&keys, &stored_order);
        if from >= pinned_ids.len() || to >= pinned_ids.len() || from == to {
            return Ok(false);
        }
        let moved = pinned_ids.remove(from);
        pinned_ids.insert(to, moved);
        let new_letters: Vec<String> = pinned_ids
            .iter()
            .filter_map(|id| {
                keys.iter()
                    .find(|k| k.id == *id)
                    .and_then(|k| k.pin.clone())
            })
            .collect();
        let next_order = order::PinOrder::from_letters(&new_letters);
        write_pin_order(&transaction, &db_path, &next_order)?;
        transaction
            .commit()
            .map_err(|error| items::write_error(&db_path, error))?;
        Ok(true)
    }

    pub fn set_pin_letter(&mut self, id: i64, letter: &str) -> Result<bool, StoreError> {
        let db_path = self.store.dir().join(DB_FILENAME);
        let transaction = items::begin_immediate(self.store.connection(), &db_path)?;
        if !set_pin_letter_in_tx(&transaction, &db_path, &self.pin_alphabet, id, letter)? {
            return Ok(false);
        }
        transaction
            .commit()
            .map_err(|error| items::write_error(&db_path, error))?;
        Ok(true)
    }

    /// Single query over `items` and `contents.mime_type` (never `value` or `hash`), ordered by
    /// `display_order` under current `HistorySettings` (TASK-2.1.3).
    pub fn summaries(&self) -> Result<Vec<Summary>, StoreError> {
        let mut statement = self.store.connection().prepare(
            "SELECT i.id, i.title, i.pin, i.application, i.first_copied_at, i.last_copied_at, i.number_of_copies, i.ocr_state, c.mime_type
             FROM items i
             LEFT JOIN contents c ON c.item_id = i.id
             ORDER BY i.id, c.id",
        )?;
        let mut rows = statement.query([])?;
        let mut by_id: Vec<Summary> = Vec::new();
        while let Some(row) = rows.next()? {
            let id: i64 = row.get(0)?;
            let mime: Option<String> = row.get(8)?;
            if let Some(last) = by_id.last_mut().filter(|s| s.id == id) {
                if let Some(ref m) = mime {
                    last.kinds.record(m);
                }
            } else {
                let mut kinds = ContentKinds::default();
                if let Some(ref m) = mime {
                    kinds.record(m);
                }
                by_id.push(Summary {
                    id,
                    title: row.get(1)?,
                    pin: row.get(2)?,
                    application: row.get(3)?,
                    first_copied_at: row.get(4)?,
                    last_copied_at: row.get(5)?,
                    number_of_copies: row.get(6)?,
                    kinds,
                    ocr_text: row.get::<_, i64>(7)? == 1,
                });
            }
        }
        drop(rows);
        drop(statement);

        let keys: Vec<OrderKey> = by_id
            .iter()
            .map(|s| OrderKey {
                id: s.id,
                pin: s.pin.clone(),
                first_copied_at: s.first_copied_at,
                last_copied_at: s.last_copied_at,
                number_of_copies: s.number_of_copies,
            })
            .collect();
        let ordered_ids = order::display_order(
            &keys,
            &self.read_pin_order()?,
            self.settings.sort_by,
            self.settings.pin_to,
        );
        let mut ordered = Vec::with_capacity(ordered_ids.len());
        for id in ordered_ids {
            if let Ok(idx) = by_id.binary_search_by_key(&id, |s| s.id) {
                ordered.push(by_id[idx].clone());
            }
        }
        Ok(ordered)
    }

    /// Applies an item editor save (`alias`, `letter`, `content`) all-or-nothing in one
    /// `IMMEDIATE` transaction (§5.11, §5.13 D18, D21; TASK-2.1.4).
    pub fn edit(
        &mut self,
        id: i64,
        edit: Edit,
        show_special_symbols: bool,
        image_label: &str,
    ) -> Result<EditOutcome, StoreError> {
        let db_path = self.store.dir().join(DB_FILENAME);
        let transaction = items::begin_immediate(self.store.connection(), &db_path)?;
        let Some((current_title, current_is_alias, item_contents)) =
            items::item_meta_and_contents(&transaction, id)?
        else {
            return Ok(EditOutcome::Refused(Reason::NotFound));
        };

        let is_image = item_contents
            .iter()
            .any(|c| c.mime_type.starts_with("image/"));
        if is_image && edit.alias.is_some() {
            return Ok(EditOutcome::Refused(Reason::ImageAlias));
        }
        if is_image && edit.content.is_some() {
            return Ok(EditOutcome::Refused(Reason::ImageContent));
        }

        if edit.content.is_some() {
            let has_editable_text = item_contents.iter().any(|c| {
                c.mime_type == crate::content::TEXT_PLAIN_STORED
                    || c.mime_type == crate::content::HTML
                    || crate::content::RTF_NAMES.contains(&c.mime_type.as_str())
            });
            if !has_editable_text {
                return Ok(EditOutcome::Refused(Reason::UnsupportedContent));
            }
            let existing_plain =
                existing_plain_bytes(&transaction, self.store.dir(), id, &item_contents)?;
            if existing_plain
                .split(|&b| b == b'\n')
                .any(|p| p.len() > 10_000)
            {
                return Ok(EditOutcome::Refused(Reason::ParagraphTooLong));
            }
        }

        if let Some(ref letter) = edit.letter {
            if !set_pin_letter_in_tx(&transaction, &db_path, &self.pin_alphabet, id, letter)? {
                return Ok(EditOutcome::Refused(Reason::Letter));
            }
        }

        let new_plain_content = if let Some(ref text) = edit.content {
            let content = Content {
                mime_type: crate::content::TEXT_PLAIN_STORED.to_string(),
                bytes: text.as_bytes().to_vec(),
            };
            let prepared = items::prepare_contents(&self.store, std::slice::from_ref(&content))?;
            items::replace_item_contents(&transaction, &db_path, id, &content, prepared[0])?;
            Some(content)
        } else {
            None
        };

        match edit.alias {
            Some(ref alias) if !alias.trim().is_empty() => {
                let cut = cut_to_title_max_bytes(alias);
                items::update_title_and_alias(&transaction, &db_path, id, &cut, true)?;
            }
            Some(_) => {
                let source_contents = match new_plain_content {
                    Some(ref c) => vec![c.clone()],
                    None => {
                        load_source_contents(&transaction, self.store.dir(), id, &item_contents)?
                    }
                };
                let regenerated = title::generate(
                    &source_contents,
                    &current_title,
                    show_special_symbols,
                    image_label,
                );
                items::update_title_and_alias(&transaction, &db_path, id, &regenerated, false)?;
            }
            None => {
                if let Some(ref c) = new_plain_content {
                    if !current_is_alias {
                        let regenerated = title::generate(
                            std::slice::from_ref(c),
                            &current_title,
                            show_special_symbols,
                            image_label,
                        );
                        items::update_title_and_alias(
                            &transaction,
                            &db_path,
                            id,
                            &regenerated,
                            false,
                        )?;
                    }
                }
            }
        }

        // a content edit can grow the store past its budget like an add can; the edited item is
        // kept, as an added one is (D22; Phase-2.1 security review L3)
        let byte_trimmed = if new_plain_content.is_some() {
            self.trim_bytes(&transaction, &db_path, Some(id))?
        } else {
            0
        };
        transaction
            .commit()
            .map_err(|error| items::write_error(&db_path, error))?;
        if new_plain_content.is_some() || byte_trimmed > 0 {
            self.store.remove_orphans()?;
        }
        Ok(EditOutcome::Saved)
    }

    /// §5.5's start-up half: drop letters no item holds, duplicates and `""`; append held
    /// letters that are missing, in id order; write back only when something changed.
    fn repair_pin_order(&mut self) -> Result<(), StoreError> {
        let stored = self.read_pin_order()?;
        let held = items::pinned_letters(self.store.connection())?;
        let repaired = order::repair_pin_order(&stored, &held);
        if repaired != stored {
            let db_path = self.store.dir().join(DB_FILENAME);
            write_pin_order(self.store.connection(), &db_path, &repaired)?;
        }
        Ok(())
    }

    fn read_pin_order(&self) -> Result<Vec<String>, StoreError> {
        read_pin_order_conn(self.store.connection())
    }
}

pub(crate) fn set_pin_letter_in_tx(
    connection: &rusqlite::Connection,
    db_path: &Path,
    alphabet: &[char],
    id: i64,
    letter: &str,
) -> Result<bool, StoreError> {
    let mut chars = letter.chars();
    let Some(ch) = chars.next() else {
        return Ok(false);
    };
    if chars.next().is_some() || !alphabet.contains(&ch) {
        return Ok(false);
    }
    let Some(Some(old_letter)) = items::pin_of(connection, id)? else {
        return Ok(false);
    };
    if old_letter == letter {
        return Ok(false);
    }
    let held = items::pinned_letters(connection)?;
    if held
        .iter()
        .any(|(other_id, other_pin)| *other_id != id && other_pin == letter)
    {
        return Ok(false);
    }
    items::update_pin(connection, db_path, id, Some(letter))?;
    let stored_order = read_pin_order_conn(connection)?;
    let next_order = order::PinOrder::replace(&stored_order, Some(old_letter.as_str()), letter);
    write_pin_order(connection, db_path, &next_order)?;
    Ok(true)
}

fn read_pin_order_conn(connection: &rusqlite::Connection) -> Result<Vec<String>, StoreError> {
    let value: Option<String> = connection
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

/// Replaces `meta.pin_order`; takes the connection so `clear_all` can write the empty array
/// inside its delete transaction (TASK-1.1.3, TASK-1.1.4).
fn write_pin_order(
    connection: &rusqlite::Connection,
    db_path: &Path,
    letters: &[String],
) -> Result<(), StoreError> {
    let value = serde_json::to_string(letters).map_err(|_| StoreError::Write {
        path: db_path.to_path_buf(),
        source: std::io::Error::other("pin order does not serialise"),
    })?;
    connection
        .execute(
            "INSERT INTO meta (key, value) VALUES ('pin_order', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [value],
        )
        .map_err(|error| items::write_error(db_path, error))?;
    Ok(())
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

fn existing_plain_bytes(
    connection: &rusqlite::Connection,
    dir: &Path,
    id: i64,
    item_contents: &[super::StoredContent],
) -> Result<Vec<u8>, StoreError> {
    if item_contents
        .iter()
        .any(|c| c.mime_type == crate::content::TEXT_PLAIN_STORED)
    {
        return items::read_content_conn(connection, dir, id, crate::content::TEXT_PLAIN_STORED);
    }
    if let Some(rtf) = item_contents
        .iter()
        .find(|c| crate::content::RTF_NAMES.contains(&c.mime_type.as_str()))
    {
        let raw = items::read_content_conn(connection, dir, id, &rtf.mime_type)?;
        return Ok(crate::richtext::rtf_to_text(&raw).into_bytes());
    }
    if item_contents
        .iter()
        .any(|c| c.mime_type == crate::content::HTML)
    {
        let raw = items::read_content_conn(connection, dir, id, crate::content::HTML)?;
        return Ok(crate::richtext::html_to_text(&raw).into_bytes());
    }
    Ok(Vec::new())
}

fn load_source_contents(
    connection: &rusqlite::Connection,
    dir: &Path,
    id: i64,
    item_contents: &[super::StoredContent],
) -> Result<Vec<Content>, StoreError> {
    let mut contents = Vec::with_capacity(item_contents.len());
    for content in item_contents
        .iter()
        .filter(|c| title::is_source_type(&c.mime_type))
    {
        let bytes = items::read_content_conn(connection, dir, id, &content.mime_type)?;
        contents.push(Content {
            mime_type: content.mime_type.clone(),
            bytes,
        });
    }
    Ok(contents)
}

fn cut_to_title_max_bytes(text: &str) -> String {
    if text.len() <= title::TITLE_MAX_BYTES {
        return text.to_string();
    }
    let mut total_bytes = 0;
    let mut out = String::with_capacity(title::TITLE_MAX_BYTES);
    for g in unicode_segmentation::UnicodeSegmentation::graphemes(text, true) {
        if total_bytes + g.len() > title::TITLE_MAX_BYTES {
            break;
        }
        out.push_str(g);
        total_bytes += g.len();
    }
    out
}
