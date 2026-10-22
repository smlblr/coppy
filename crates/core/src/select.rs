//! Selection actions (`HistoryItemAction` with ⌘ → Ctrl, ⌥ → Alt) and clipboard write-back
//! offer construction with §4.3 aliases and the `application/x-linuxxy` marker (TASK-2.1.4;
//! PROJECT-PLAN §4.3, §5.7).

use crate::content::{
    FILES_WRITE_BACK_NAMES, LINUXXY_MARKER, QT_IMAGE, RTF_NAMES, TEXT_PLAIN_STORED,
    TEXT_PLAIN_WRITE_BACK_NAMES, URI_LIST,
};
use crate::store::StoredItem;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Modifiers {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Action {
    pub copy: bool,
    pub paste: bool,
    pub plain: bool,
}

impl Action {
    pub const COPY: Self = Self {
        copy: true,
        paste: false,
        plain: false,
    };
    pub const COPY_PLAIN: Self = Self {
        copy: true,
        paste: false,
        plain: true,
    };
    pub const PASTE: Self = Self {
        copy: true,
        paste: true,
        plain: false,
    };
    pub const PASTE_PLAIN: Self = Self {
        copy: true,
        paste: true,
        plain: true,
    };
}

/// PROJECT-PLAN §5.7: 20 defined cells across (none, Ctrl, Alt, Alt+Shift, Ctrl+Shift) ×
/// `(paste_by_default, remove_formatting_by_default)`; undefined modifier combinations fall back
/// to `Action::COPY` (§5.13 D16).
pub fn action_for(
    mods: Modifiers,
    paste_by_default: bool,
    remove_formatting_by_default: bool,
) -> Action {
    match (
        mods.ctrl,
        mods.alt,
        mods.shift,
        paste_by_default,
        remove_formatting_by_default,
    ) {
        // none
        (false, false, false, false, false) => Action::COPY,
        (false, false, false, false, true) => Action::COPY_PLAIN,
        (false, false, false, true, false) => Action::PASTE,
        (false, false, false, true, true) => Action::PASTE_PLAIN,
        // Ctrl
        (true, false, false, false, false) => Action::COPY,
        (true, false, false, false, true) => Action::COPY,
        (true, false, false, true, false) => Action::PASTE,
        (true, false, false, true, true) => Action::PASTE_PLAIN,
        // Alt
        (false, true, false, false, false) => Action::PASTE,
        (false, true, false, false, true) => Action::PASTE_PLAIN,
        (false, true, false, true, false) => Action::COPY,
        (false, true, false, true, true) => Action::COPY,
        // Alt+Shift
        (false, true, true, false, false) => Action::PASTE_PLAIN,
        (false, true, true, false, true) => Action::PASTE,
        (false, true, true, true, false) => Action::COPY,
        (false, true, true, true, true) => Action::COPY,
        // Ctrl+Shift
        (true, false, true, false, false) => Action::COPY,
        (true, false, true, false, true) => Action::COPY,
        (true, false, true, true, false) => Action::PASTE_PLAIN,
        (true, false, true, true, true) => Action::PASTE,
        // Undefined combinations (Shift alone, Ctrl+Alt, Ctrl+Alt+Shift) -> copy (D16).
        _ => Action::COPY,
    }
}

#[derive(Clone, PartialEq, Eq)]
pub enum OfferSource {
    Stored {
        mime_type: String,
    },
    Derived(Vec<u8>),
    /// `x-special/gnome-copied-files` built by `gnome_copied_files` from the stored
    /// `text/uri-list` when its bytes were not loaded (a blob, or an item read without values) —
    /// never an empty list (Phase-2.1 security review L5).
    GnomeCopiedFilesFrom {
        mime_type: String,
    },
    Marker,
}

// File URIs are clipboard contents: `Debug` shows sizes only (§16.5, Phase-2.1 security review L2).
impl std::fmt::Debug for OfferSource {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Stored { mime_type } => formatter
                .debug_struct("Stored")
                .field("mime_type", mime_type)
                .finish(),
            Self::Derived(bytes) => formatter
                .debug_struct("Derived")
                .field("size", &bytes.len())
                .finish(),
            Self::GnomeCopiedFilesFrom { mime_type } => formatter
                .debug_struct("GnomeCopiedFilesFrom")
                .field("mime_type", mime_type)
                .finish(),
            Self::Marker => formatter.write_str("Marker"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfferEntry {
    pub mime_type: String,
    pub source: OfferSource,
}

/// Builds the write-back offer in stored order with §4.3 aliases and the trailing
/// `application/x-linuxxy` marker (§5.7; TASK-2.1.4).
pub fn write_back_offer(item: &StoredItem, plain: bool) -> Vec<OfferEntry> {
    let has_plain = item
        .contents
        .iter()
        .any(|c| c.mime_type == TEXT_PLAIN_STORED);
    let filter_plain = plain && has_plain;

    let mut entries: Vec<OfferEntry> = Vec::new();
    for content in &item.contents {
        if filter_plain && content.mime_type != TEXT_PLAIN_STORED && content.mime_type != URI_LIST {
            continue;
        }
        let stored_mime = content.mime_type.as_str();
        // Items captured before C-035 keep Qt's raw image; a target that prefers it gets
        // bytes no other process can decode, so the picture goes out as its PNG only.
        if stored_mime == QT_IMAGE {
            continue;
        }
        if stored_mime == TEXT_PLAIN_STORED {
            for alias in TEXT_PLAIN_WRITE_BACK_NAMES {
                push_unique(
                    &mut entries,
                    alias,
                    OfferSource::Stored {
                        mime_type: content.mime_type.clone(),
                    },
                );
            }
        } else if RTF_NAMES.contains(&stored_mime) {
            push_unique(
                &mut entries,
                stored_mime,
                OfferSource::Stored {
                    mime_type: content.mime_type.clone(),
                },
            );
            for alias in RTF_NAMES {
                push_unique(
                    &mut entries,
                    alias,
                    OfferSource::Stored {
                        mime_type: content.mime_type.clone(),
                    },
                );
            }
        } else if stored_mime == URI_LIST {
            push_unique(
                &mut entries,
                URI_LIST,
                OfferSource::Stored {
                    mime_type: content.mime_type.clone(),
                },
            );
            let copied_files = match content.value.as_deref() {
                Some(uri_bytes) => OfferSource::Derived(gnome_copied_files(uri_bytes)),
                None => OfferSource::GnomeCopiedFilesFrom {
                    mime_type: content.mime_type.clone(),
                },
            };
            push_unique(&mut entries, FILES_WRITE_BACK_NAMES[0], copied_files);
            push_unique(
                &mut entries,
                FILES_WRITE_BACK_NAMES[1],
                OfferSource::Derived(b"0".to_vec()),
            );
        } else if stored_mime.contains('/') {
            push_unique(
                &mut entries,
                stored_mime,
                OfferSource::Stored {
                    mime_type: content.mime_type.clone(),
                },
            );
        }
        // An X11 target name (`COMPOUND_TEXT`) offered by a Wayland client reads back empty (C-032).
    }

    entries.push(OfferEntry {
        mime_type: LINUXXY_MARKER.to_string(),
        source: OfferSource::Marker,
    });
    entries
}

/// RFC 2483 `text/uri-list` → `x-special/gnome-copied-files` (`copy\n<uri1>\n<uri2>`, no trailing
/// newline, `#` comments and empty lines stripped; PROJECT-PLAN §4.3).
pub fn gnome_copied_files(uri_list: &[u8]) -> Vec<u8> {
    let text = String::from_utf8_lossy(uri_list);
    let mut out = String::from("copy");
    for raw_line in text.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        out.push('\n');
        out.push_str(line);
    }
    out.into_bytes()
}

fn push_unique(entries: &mut Vec<OfferEntry>, mime_type: &str, source: OfferSource) {
    if mime_type != LINUXXY_MARKER && !entries.iter().any(|e| e.mime_type == mime_type) {
        entries.push(OfferEntry {
            mime_type: mime_type.to_string(),
            source,
        });
    }
}
