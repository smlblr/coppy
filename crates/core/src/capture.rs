//! PROJECT-PLAN §5.1's capture pipeline as pure orchestration over a `SelectionReader`
//! (TASK-1.2.3): `rules` in Maccy's order, the byte reads, the empty and regexp checks, the
//! C-009 group check and `History::add`. The GNOME backend implements the reader in TASK-1.3.2;
//! KDE follows in M5 without touching this code.

use crate::clock::Clock;
use crate::content::{Content, NewItem, is_group_type};
use crate::rules::{self, CaptureSettings, SelectionEvent, SettingsEffect, SkipReason};
use crate::store::{History, StoreError};
use crate::title;

/// The per-type read cap (spike S4 outcome B; PROJECT-PLAN §5.1, C-008).
pub const MAX_TYPE_BYTES: usize = 10 * 1024 * 1024;

/// PROJECT-PLAN §5.1 step 4, C-011: types read per copy, in read order (§5.13 D20).
pub const MAX_CAPTURE_TYPES: usize = 32;

/// PROJECT-PLAN §5.1 step 4, C-011: bytes kept per copy (§5.13 D20).
pub const MAX_CAPTURE_BYTES: usize = 64 * 1024 * 1024;

const _: () = assert!(5 * MAX_TYPE_BYTES <= MAX_CAPTURE_BYTES);

/// A read failure. `Stale` aborts the whole capture silently — the newer change has its own
/// event (§5.1 step 4); `Failed` skips that type and keeps the rest (§15 item 9). The string
/// names a cause (a D-Bus error name, an errno), never bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadError {
    Stale,
    Failed(String),
}

/// Reads one representation of a selection. The GNOME backend streams it through `ReadSelection`
/// and a pipe (TASK-1.3.2); tests use an in-memory reader.
pub trait SelectionReader {
    /// `mime` is the offered name (`ChosenType::read_as`); the caller stores the bytes under
    /// `stored_as` (§4.3). An implementation stops reading past `MAX_TYPE_BYTES` and answers
    /// `Failed` (C-008); the pipeline's own check is a second guard, not the bound on memory.
    fn read(&mut self, serial: u64, mime: &str) -> Result<Vec<u8>, ReadError>;
}

/// The marker `CaptureOutcome::Aborted` carries: the bridge answered `Stale` (§5.1 step 4);
/// Phase-1.3 turns it into the `Error.Stale` D-Bus name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stale;

/// What one event produced. `Paused` is a *write* failure that pauses capture until the next
/// successful write (§15 item 10) — not `SkipReason::Paused`, the user's "ignore events"; the
/// names collide in PHASE-1.2-PLAN, these comments say which is which.
#[derive(Debug)]
pub enum CaptureOutcome {
    Skipped(SkipReason),
    Stored {
        id: i64,
        merged: bool,
        /// True when the clipboard owner is Linuxxy itself (a write-back echo).
        from_linuxxy: bool,
    },
    Aborted(Stale),
    Paused(StoreError),
}

/// §5.1 end to end, in the spec's order. Returns the outcome and the one settings write-back the
/// app must perform — `Some(ClearIgnoreFlags)` exactly when step 1 consumed "ignore next"; every
/// other path returns `None`.
pub fn on_selection_changed(
    event: &SelectionEvent,
    settings: &CaptureSettings,
    reader: &mut impl SelectionReader,
    history: &mut History,
    clock: &impl Clock,
) -> (CaptureOutcome, Option<SettingsEffect>) {
    if let Err(reason) = rules::check_selection(event.selection) {
        return skipped(event, reason, None);
    }
    if let Err((reason, effect)) = rules::check_paused(settings) {
        return skipped(event, reason, effect);
    }
    let wanted = match rules::check_offer(&event.mime_types, settings) {
        Ok(wanted) => wanted,
        Err(reason) => return skipped(event, reason, None),
    };
    let app = rules::source_app(&event.app_id, &event.wm_class);
    if let Err(reason) = rules::check_app(app, settings) {
        return skipped(event, reason, None);
    }

    // step 4: read in `choose_types` order, bounded by MAX_CAPTURE_TYPES and MAX_CAPTURE_BYTES (C-011)
    let mut contents = Vec::new();
    let mut total_bytes = 0;
    for chosen in wanted.iter().take(MAX_CAPTURE_TYPES) {
        match reader.read(event.serial, &chosen.read_as) {
            Ok(bytes) if bytes.len() <= MAX_TYPE_BYTES => {
                if total_bytes + bytes.len() > MAX_CAPTURE_BYTES {
                    tracing::warn!(
                        mime_type = ?chosen.stored_as,
                        "per-copy budget"
                    );
                    break;
                }
                total_bytes += bytes.len();
                contents.push(Content {
                    mime_type: chosen.stored_as.clone(),
                    bytes,
                });
            }
            Ok(_) => tracing::warn!(
                mime_type = ?chosen.stored_as,
                cap = MAX_TYPE_BYTES,
                "read over the per-type cap; type skipped"
            ),
            Err(ReadError::Stale) => {
                tracing::debug!(
                    serial = event.serial,
                    mime_types = ?event.mime_types,
                    app = ?app,
                    "capture aborted: stale"
                );
                return (CaptureOutcome::Aborted(Stale), None);
            }
            Err(ReadError::Failed(cause)) => tracing::warn!(
                mime_type = ?chosen.stored_as,
                cause = ?cause,
                "read failed; type skipped"
            ),
        }
    }

    if let Err(reason) = rules::check_empty(&contents) {
        return skipped(event, reason, None);
    }
    if let Err(reason) = rules::check_regexps(&contents, &settings.ignore_regexp) {
        return skipped(event, reason, None);
    }
    // C-009: "other" types ride only beside a group type, and a group type can still fail to
    // read — without this, `History::add` would see an item of transient types only
    if !contents
        .iter()
        .any(|content| is_group_type(&content.mime_type))
    {
        return skipped(event, SkipReason::NoContent, None);
    }

    let mime_types: Vec<String> = contents
        .iter()
        .map(|content| content.mime_type.clone())
        .collect();
    let sizes: Vec<usize> = contents.iter().map(|content| content.bytes.len()).collect();
    let now = clock.now_ms();
    let item = NewItem {
        application: app.map(String::from),
        first_copied_at: now,
        last_copied_at: now,
        number_of_copies: 1,
        pin: None,
        title: title::generate(
            &contents,
            "",
            settings.show_special_symbols,
            &settings.image_label,
        ),
        title_is_alias: false,
        contents,
    };
    match history.add(item) {
        Ok(outcome) => {
            tracing::debug!(
                serial = event.serial,
                id = outcome.id,
                merged = outcome.merged,
                mime_types = ?mime_types,
                sizes = ?sizes,
                app = ?app,
                "capture stored"
            );
            (
                CaptureOutcome::Stored {
                    id: outcome.id,
                    merged: outcome.merged,
                    from_linuxxy: event.from_linuxxy,
                },
                None,
            )
        }
        Err(error) => {
            tracing::debug!(
                serial = event.serial,
                mime_types = ?mime_types,
                sizes = ?sizes,
                app = ?app,
                // a blob write error's path names the content hash (Phase-1.2 review)
                write = matches!(error, StoreError::Write { .. }),
                "capture paused: write failed"
            );
            (CaptureOutcome::Paused(error), None)
        }
    }
}

/// One `debug!` per skipped outcome naming the reason, the serial, the offered MIME types and
/// the app id; never contents (§16.5).
fn skipped(
    event: &SelectionEvent,
    reason: SkipReason,
    effect: Option<SettingsEffect>,
) -> (CaptureOutcome, Option<SettingsEffect>) {
    tracing::debug!(
        serial = event.serial,
        reason = ?reason,
        mime_types = ?event.mime_types,
        app_id = ?event.app_id,
        wm_class = ?event.wm_class,
        "capture skipped"
    );
    (CaptureOutcome::Skipped(reason), effect)
}
