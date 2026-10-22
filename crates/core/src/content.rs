//! The content model and §4.3 type normalisation: what an item's contents are made of, and the
//! one function that turns the MIME list a source offers into the types Linuxxy reads and stores
//! (TASK-1.1.1; PROJECT-PLAN §4.3, §5.1, §5.2).

/// The password-manager marker: its presence drops the whole capture before any byte is read
/// (PROJECT-PLAN §5.1) — `choose_types` must not let it into an item either.
pub const SECRET_HINT: &str = "x-kde-passwordManagerHint";

/// XWayland's bridge targets, offered through Mutter but meaningless to store (PROJECT-PLAN §4.3).
pub const X11_META: [&str; 8] = [
    "TARGETS",
    "MULTIPLE",
    "TIMESTAMP",
    "SAVE_TARGETS",
    "DELETE",
    "INSERT_PROPERTY",
    "INSERT_SELECTION",
    "CLIPBOARD_MANAGER",
];

/// Excluded from the §5.2 supersede comparison: the two Chromium source markers, Firefox's
/// source-URL marker and Linuxxy's own write-back marker (PROJECT-PLAN §5.2).
pub const TRANSIENT: [&str; 4] = [
    "application/x-linuxxy",
    "chromium/x-source-url",
    "chromium/x-internal-source-rfh-token",
    "text/x-moz-url-priv",
];

/// Linuxxy's own write-back marker — written on write-back, never stored (PROJECT-PLAN §4.3).
pub const LINUXXY_MARKER: &str = "application/x-linuxxy";

/// The plain-text names in §4.3's preference order: the first offered is what the source is asked
/// for, and every one of them is stored as [`TEXT_PLAIN_STORED`].
pub const TEXT_PLAIN_NAMES: [&str; 5] = [
    "text/plain;charset=utf-8",
    "text/plain",
    "UTF8_STRING",
    "STRING",
    "TEXT",
];
pub(crate) const TEXT_PLAIN_STORED: &str = "text/plain;charset=utf-8";

/// What write-back offers plain text as. The X11 names are left to the compositor's XWayland
/// bridge: offered by a Wayland client they read back empty, and xterm pastes nothing (C-032).
pub const TEXT_PLAIN_WRITE_BACK_NAMES: [&str; 2] = ["text/plain;charset=utf-8", "text/plain"];

/// `text/rtf` first: §4.3 normalises this pair to one stored name.
pub(crate) const RTF_NAMES: [&str; 2] = ["text/rtf", "application/rtf"];
pub(crate) const HTML: &str = "text/html";
/// Qt's own raw image, offered beside `image/png` by every Qt app: an image encoding (C-035).
pub(crate) const QT_IMAGE: &str = "application/x-qt-image";
pub(crate) const URI_LIST: &str = "text/uri-list";

/// Names §4.3 re-creates on write-back, so they are dropped rather than stored (TASK-1.1.1).
pub(crate) const FILES_WRITE_BACK_NAMES: [&str; 2] = [
    "x-special/gnome-copied-files",
    "application/x-kde-cutselection",
];

/// The `enabled-types` storage groups (PROJECT-PLAN §4.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    Text,
    Images,
    Files,
}

impl Group {
    /// The `enabled-types` strings; an unknown value is an error the caller handles, never a
    /// silent default — the same contract as `SortBy`/`PinTo::from_setting` (TASK-1.2.1).
    pub fn from_setting(value: &str) -> Result<Self, crate::order::UnknownSetting> {
        match value {
            "text" => Ok(Self::Text),
            "images" => Ok(Self::Images),
            "files" => Ok(Self::Files),
            other => Err(crate::order::UnknownSetting(other.to_string())),
        }
    }
}

/// One type to read and store: ask the source for `read_as` (an offered name), persist the bytes
/// under `stored_as` (the §4.3 normalised name).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChosenType {
    pub read_as: String,
    pub stored_as: String,
}

/// One stored content row (§4.2): the bytes under their normalised MIME name.
#[derive(Clone, PartialEq, Eq)]
pub struct Content {
    pub mime_type: String,
    pub bytes: Vec<u8>,
}

/// §16.5: logs must not carry clipboard contents, so `Debug` prints MIME types and sizes only
/// (Phase-1.1 review carry-over; TASK-1.2.3).
impl std::fmt::Debug for Content {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Content")
            .field("mime_type", &self.mime_type)
            .field("size", &self.bytes.len())
            .finish()
    }
}

/// A new item as the capture pipeline builds it — the §4.2 columns without the id and the hash
/// (hashing is persistence, TASK-1.1.2). `pin`: `None` unpinned, `Some("")` pinned without a key,
/// `Some("<letter>")` pinned (PROJECT-PLAN §5.5).
#[derive(Clone, PartialEq, Eq)]
pub struct NewItem {
    pub application: Option<String>,
    pub first_copied_at: i64,
    pub last_copied_at: i64,
    pub number_of_copies: i64,
    pub pin: Option<String>,
    pub title: String,
    pub title_is_alias: bool,
    pub contents: Vec<Content>,
}

impl std::fmt::Debug for NewItem {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("NewItem")
            .field("application", &self.application)
            .field("first_copied_at", &self.first_copied_at)
            .field("last_copied_at", &self.last_copied_at)
            .field("number_of_copies", &self.number_of_copies)
            .field("pin", &self.pin)
            .field("title", &redacted_title(&self.title))
            .field("title_is_alias", &self.title_is_alias)
            .field("contents", &self.contents)
            .finish()
    }
}

/// The one rendering a title gets in a `Debug` output: its length, never its text (§16.5).
pub(crate) fn redacted_title(title: &str) -> String {
    format!("<redacted, {} chars>", title.chars().count())
}

/// §4.3's normalisation in §5.1's read order: the plain-text type, `text/html`, the RTF type,
/// `text/uri-list`, the one image type, then every remaining offered type in offer order.
///
/// A remaining type ("follows the item") is kept only when at least one group type was chosen:
/// with nothing else to store, a lone `chromium/x-source-url` is not an item.
pub fn choose_types(offered: &[String], enabled: &[Group]) -> Vec<ChosenType> {
    let has = |name: &str| offered.iter().any(|offer| offer == name);
    let mut chosen: Vec<ChosenType> = Vec::new();

    if enabled.contains(&Group::Text) {
        if let Some(name) = TEXT_PLAIN_NAMES.iter().find(|name| has(name)) {
            chosen.push(ChosenType {
                read_as: name.to_string(),
                stored_as: TEXT_PLAIN_STORED.to_string(),
            });
        }
        if has(HTML) {
            chosen.push(same(HTML));
        }
        if let Some(name) = RTF_NAMES.iter().find(|name| has(name)) {
            chosen.push(same(name));
        }
    }
    if enabled.contains(&Group::Files) && has(URI_LIST) {
        chosen.push(same(URI_LIST));
    }
    if enabled.contains(&Group::Images) {
        let image: Option<&str> = if has("image/png") {
            Some("image/png")
        } else {
            offered
                .iter()
                .find(|name| name.starts_with("image/"))
                .map(String::as_str)
        };
        if let Some(name) = image {
            chosen.push(same(name));
        }
    }

    if chosen.is_empty() {
        return chosen;
    }

    for name in offered {
        let disabled_group = match name.as_str() {
            HTML => !enabled.contains(&Group::Text),
            URI_LIST => !enabled.contains(&Group::Files),
            _ => false,
        };
        if is_never_stored(name)
            || is_write_back_alias(name)
            || name.starts_with("image/") // one image encoding only (§4.3)
            || name == QT_IMAGE
            || disabled_group
            || chosen.iter().any(|c| c.stored_as == *name)
        {
            continue;
        }
        chosen.push(same(name));
    }
    chosen
}

fn same(name: &str) -> ChosenType {
    ChosenType {
        read_as: name.to_string(),
        stored_as: name.to_string(),
    }
}

fn is_never_stored(name: &str) -> bool {
    name == SECRET_HINT || name == LINUXXY_MARKER || X11_META.contains(&name)
}

/// C-009's "beside a text, images or files type": the stored names that make an item. `capture`
/// checks this after the reads — a group type can still fail to read, and then the offer records
/// nothing (TASK-1.2.3).
pub fn is_group_type(stored_as: &str) -> bool {
    stored_as == TEXT_PLAIN_STORED
        || stored_as == HTML
        || RTF_NAMES.contains(&stored_as)
        || stored_as == URI_LIST
        || stored_as.starts_with("image/")
}

/// §4.3 keeps one stored copy where Linux offers many names for the same thing; these names are
/// re-created on write-back (TASK-1.1.1), so they must not come back as "other" types.
fn is_write_back_alias(name: &str) -> bool {
    TEXT_PLAIN_NAMES.contains(&name)
        || RTF_NAMES.contains(&name)
        || FILES_WRITE_BACK_NAMES.contains(&name)
}

#[cfg(test)]
mod tests {
    use super::{Group, LINUXXY_MARKER, SECRET_HINT, X11_META, choose_types, is_group_type};

    const ALL: [Group; 3] = [Group::Text, Group::Images, Group::Files];

    fn chosen(offered: &[&str], enabled: &[Group]) -> Vec<(String, String)> {
        let offered: Vec<String> = offered.iter().map(|name| name.to_string()).collect();
        choose_types(&offered, enabled)
            .into_iter()
            .map(|c| (c.read_as, c.stored_as))
            .collect()
    }

    fn pair(name: &str) -> (String, String) {
        (name.to_string(), name.to_string())
    }

    #[test]
    fn each_plain_text_name_alone_is_read_as_itself_and_stored_as_utf8() {
        for name in [
            "text/plain;charset=utf-8",
            "text/plain",
            "UTF8_STRING",
            "STRING",
            "TEXT",
        ] {
            assert_eq!(
                chosen(&[name], &ALL),
                vec![(name.to_string(), "text/plain;charset=utf-8".to_string())],
                "offered alone: {name}"
            );
        }
    }

    #[test]
    fn a_qt_screenshot_stores_its_png_and_not_qts_raw_image() {
        // Flameshot (Qt 6) offers image/png and application/x-qt-image: the raw one is ~10× the
        // PNG and a second encoding of the same picture (§4.3, C-035).
        assert_eq!(
            chosen(&["image/png", "application/x-qt-image"], &ALL),
            vec![pair("image/png")]
        );
    }

    #[test]
    fn plain_text_preference_outranks_the_offer_order() {
        let reversed = [
            "TEXT",
            "STRING",
            "UTF8_STRING",
            "text/plain",
            "text/plain;charset=utf-8",
        ];
        assert_eq!(
            chosen(&reversed, &ALL),
            vec![pair("text/plain;charset=utf-8")]
        );
    }

    #[test]
    fn chromium_owner_offer_matches_the_2026_10_13_measurement() {
        let offered = [
            "chromium/x-source-url",
            "STRING",
            "TEXT",
            "UTF8_STRING",
            "text/plain;charset=utf-8",
            "text/plain",
            "text/plain;charset=utf-8",
            "chromium/x-internal-source-rfh-token",
        ];
        assert_eq!(
            chosen(&offered, &ALL),
            vec![
                pair("text/plain;charset=utf-8"),
                pair("chromium/x-source-url"),
                pair("chromium/x-internal-source-rfh-token"),
            ]
        );
    }

    #[test]
    fn rtf_offered_both_ways_normalises_to_one_name() {
        assert_eq!(
            chosen(&["text/rtf", "application/rtf"], &ALL),
            vec![pair("text/rtf")]
        );
        assert_eq!(
            chosen(&["application/rtf"], &ALL),
            vec![pair("application/rtf")]
        );
    }

    #[test]
    fn one_image_encoding_only() {
        assert_eq!(
            chosen(&["image/jpeg", "image/png", "image/bmp"], &ALL),
            vec![pair("image/png")]
        );
        assert_eq!(
            chosen(&["image/jpeg", "image/bmp"], &ALL),
            vec![pair("image/jpeg")]
        );
        assert_eq!(chosen(&["image/bmp"], &ALL), vec![pair("image/bmp")]);
    }

    #[test]
    fn files_offer_keeps_only_text_uri_list() {
        assert_eq!(
            chosen(
                &[
                    "text/uri-list",
                    "x-special/gnome-copied-files",
                    "application/x-kde-cutselection",
                ],
                &ALL
            ),
            vec![pair("text/uri-list")]
        );
    }

    #[test]
    fn never_stored_names_never_come_back() {
        let never = X11_META
            .iter()
            .copied()
            .chain([SECRET_HINT, LINUXXY_MARKER]);
        for name in never {
            assert_eq!(
                chosen(&["text/plain", name], &ALL),
                vec![(
                    "text/plain".to_string(),
                    "text/plain;charset=utf-8".to_string()
                )],
                "offered beside text/plain: {name}"
            );
            assert!(
                chosen(&[name], &ALL).is_empty(),
                "offered alone it must not make an item: {name}"
            );
        }
    }

    #[test]
    fn disabled_groups_drop_exactly_their_types() {
        let offered = [
            "text/plain",
            "text/html",
            "text/rtf",
            "application/rtf",
            "text/uri-list",
            "image/png",
            "text/x-custom",
        ];
        let text = (
            "text/plain".to_string(),
            "text/plain;charset=utf-8".to_string(),
        );
        let html = pair("text/html");
        let rtf = pair("text/rtf");
        let files = pair("text/uri-list");
        let image = pair("image/png");
        let other = pair("text/x-custom");

        assert_eq!(
            chosen(&offered, &ALL),
            vec![
                text.clone(),
                html.clone(),
                rtf.clone(),
                files.clone(),
                image.clone(),
                other.clone(),
            ]
        );
        assert_eq!(
            chosen(&offered, &[Group::Images, Group::Files]),
            vec![files.clone(), image.clone(), other.clone()]
        );
        assert_eq!(
            chosen(&offered, &[Group::Text, Group::Files]),
            vec![
                text.clone(),
                html.clone(),
                rtf.clone(),
                files.clone(),
                other.clone()
            ]
        );
        assert_eq!(
            chosen(&offered, &[Group::Text, Group::Images]),
            vec![text, html, rtf, image, other]
        );
        assert!(chosen(&offered, &[]).is_empty());
    }

    #[test]
    fn other_types_alone_do_not_make_an_item() {
        assert!(chosen(&["chromium/x-source-url", "text/x-custom"], &ALL).is_empty());
    }

    #[test]
    fn mixed_offer_follows_the_read_order() {
        assert_eq!(
            chosen(
                &[
                    "image/png",
                    "text/x-custom",
                    "text/uri-list",
                    "text/html",
                    "UTF8_STRING",
                ],
                &ALL
            ),
            vec![
                (
                    "UTF8_STRING".to_string(),
                    "text/plain;charset=utf-8".to_string()
                ),
                pair("text/html"),
                pair("text/uri-list"),
                pair("image/png"),
                pair("text/x-custom"),
            ]
        );
    }

    #[test]
    fn group_from_setting_maps_the_three_values_and_rejects_others() {
        assert_eq!(Group::from_setting("text"), Ok(Group::Text));
        assert_eq!(Group::from_setting("images"), Ok(Group::Images));
        assert_eq!(Group::from_setting("files"), Ok(Group::Files));
        assert_eq!(
            Group::from_setting("nope"),
            Err(crate::order::UnknownSetting("nope".to_string()))
        );
    }

    #[test]
    fn group_types_are_the_stored_text_html_rtf_uri_and_image_names() {
        for name in [
            "text/plain;charset=utf-8",
            "text/html",
            "text/rtf",
            "application/rtf",
            "text/uri-list",
            "image/png",
            "image/jpeg",
        ] {
            assert!(is_group_type(name), "{name}");
        }
        for name in ["chromium/x-source-url", "text/x-custom", "UTF8_STRING", ""] {
            assert!(!is_group_type(name), "{name}");
        }
    }
}
