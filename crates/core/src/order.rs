//! Display order and pin-order repair — pure, so the trim and the supersede search run on the
//! exact rules M2's popup reuses (TASK-1.1.3; PROJECT-PLAN §5.5).

/// `sort-by` (PROJECT-PLAN §4.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortBy {
    LastCopiedAt,
    FirstCopiedAt,
    NumberOfCopies,
}

/// `pin-to` (PROJECT-PLAN §4.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinTo {
    Top,
    Bottom,
}

/// An unknown `sort-by` / `pin-to` string from the caller — an error it handles, never a silent
/// default (TASK-1.1.3).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown setting value {0:?}")]
pub struct UnknownSetting(pub String);

/// The fields ordering needs, nothing else (TASK-1.1.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrderKey {
    pub id: i64,
    pub pin: Option<String>,
    pub first_copied_at: i64,
    pub last_copied_at: i64,
    pub number_of_copies: i64,
}

impl SortBy {
    pub fn from_setting(value: &str) -> Result<Self, UnknownSetting> {
        match value {
            "last-copied-at" => Ok(Self::LastCopiedAt),
            "first-copied-at" => Ok(Self::FirstCopiedAt),
            "number-of-copies" => Ok(Self::NumberOfCopies),
            other => Err(UnknownSetting(other.to_string())),
        }
    }
}

impl PinTo {
    pub fn from_setting(value: &str) -> Result<Self, UnknownSetting> {
        match value {
            "top" => Ok(Self::Top),
            "bottom" => Ok(Self::Bottom),
            other => Err(UnknownSetting(other.to_string())),
        }
    }
}

/// §5.5's `display_order`: the pinned segment per `pin_order`, the unpinned sorted by the chosen
/// field (strictly descending; ties → newer row first, §5.13 D17), the two joined per `pin_to`.
pub fn display_order(
    items: &[OrderKey],
    pin_order: &[String],
    sort_by: SortBy,
    pin_to: PinTo,
) -> Vec<i64> {
    let mut unpinned: Vec<&OrderKey> = items.iter().filter(|item| item.pin.is_none()).collect();
    unpinned.sort_by(|a, b| key(b, sort_by).cmp(&key(a, sort_by)).then(b.id.cmp(&a.id)));
    let unpinned_ids: Vec<i64> = unpinned.iter().map(|item| item.id).collect();
    let pinned_ids = order_pins(items, pin_order);
    match pin_to {
        PinTo::Top => pinned_ids.into_iter().chain(unpinned_ids).collect(),
        PinTo::Bottom => unpinned_ids.into_iter().chain(pinned_ids).collect(),
    }
}

/// The pinned segment: letters listed in `pin_order` in that order, then every unlisted pin
/// (including `""`) in id-ascending order (PROJECT-PLAN §5.5).
pub fn order_pins(items: &[OrderKey], pin_order: &[String]) -> Vec<i64> {
    let pinned: Vec<&OrderKey> = items.iter().filter(|item| item.pin.is_some()).collect();
    let mut ordered: Vec<i64> = Vec::new();
    for letter in pin_order {
        let listed = pinned.iter().find(|item| {
            item.pin.as_deref() == Some(letter.as_str()) && !ordered.contains(&item.id)
        });
        if let Some(item) = listed {
            ordered.push(item.id);
        }
    }
    let mut unlisted: Vec<&OrderKey> = pinned
        .iter()
        .copied()
        .filter(|item| !ordered.contains(&item.id))
        .collect();
    unlisted.sort_by_key(|item| item.id);
    ordered.extend(unlisted.iter().map(|item| item.id));
    ordered
}

/// Start-up repair of `meta.pin_order` (§5.5): drop unheld letters, duplicates and `""`, then
/// append every held letter that is missing, in id-ascending order.
pub fn repair_pin_order(stored: &[String], held: &[(i64, String)]) -> Vec<String> {
    let mut repaired: Vec<String> = Vec::new();
    for letter in stored {
        let holds = held.iter().any(|(_, held_letter)| held_letter == letter);
        if letter.is_empty() || !holds || repaired.contains(letter) {
            continue;
        }
        repaired.push(letter.clone());
    }
    let mut by_id: Vec<&(i64, String)> = held.iter().collect();
    by_id.sort_by_key(|(id, _)| *id);
    for (_, letter) in by_id {
        if letter.is_empty() || repaired.contains(letter) {
            continue;
        }
        repaired.push(letter.clone());
    }
    repaired
}

/// Maccy 2.8.0's symbol pin keys (`HistoryItem.swift:16-21` at `f0b571e`), in code-point order:
/// a pin list shows letters first, then these, as `HistoryItem.sortedPins` does.
pub const PIN_SYMBOLS: [char; 9] = ['\'', '-', '.', '/', ';', '=', '[', '\\', ']'];

const BASE_PIN_ALPHABET: [char; 30] = [
    'b', 'c', 'd', 'e', 'f', 'g', 'h', 'i', 'j', 'k', 'l', 'm', 'n', 'o', 'p', 'r', 's', 't', 'u',
    'x', 'y', '\'', '-', '.', '/', ';', '=', '[', '\\', ']',
];

pub const DEFAULT_RESERVED_SHORTCUTS: [&str; 3] = ["<Alt>p", "<Alt>BackSpace", "<Control>space"];

/// The preview's *Edit* key (TASK-2.3.4-R7, user decision 2026-10-29). Not configurable, so its
/// letter never becomes a pin key, as the pin shortcut's letter does not (§5.5).
pub const EDIT_ITEM_SHORTCUT: &str = "<Alt>e";

/// Extracts a single lowercased ASCII base letter after stripping `<…>` modifier groups
/// without GTK (TASK-2.1.3).
pub fn base_letter(accelerator: &str) -> Option<char> {
    let mut rest = accelerator;
    while rest.starts_with('<') {
        let end = rest.find('>')?;
        rest = &rest[end + 1..];
    }
    let mut chars = rest.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) if c.is_ascii_alphabetic() => Some(c.to_ascii_lowercase()),
        _ => symbol_from_keysym_name(rest),
    }
}

/// GTK writes a symbol key by its keysym name in an accelerator (`<Alt>slash`).
fn symbol_from_keysym_name(name: &str) -> Option<char> {
    let symbol = match name {
        "apostrophe" => '\'',
        "minus" => '-',
        "period" => '.',
        "slash" => '/',
        "semicolon" => ';',
        "equal" => '=',
        "bracketleft" => '[',
        "backslash" => '\\',
        "bracketright" => ']',
        _ => return None,
    };
    Some(symbol)
}

pub fn pin_alphabet(reserved: &[&str]) -> Vec<char> {
    let removed: Vec<char> = reserved
        .iter()
        .chain(std::iter::once(&EDIT_ITEM_SHORTCUT))
        .filter_map(|s| base_letter(s))
        .collect();
    BASE_PIN_ALPHABET
        .into_iter()
        .filter(|c| !removed.contains(c))
        .collect()
}

pub fn free_letters<S: AsRef<str>>(alphabet: &[char], held: &[S]) -> Vec<char> {
    alphabet
        .iter()
        .copied()
        .filter(|&c| {
            !held
                .iter()
                .any(|h| h.as_ref().chars().eq(std::iter::once(c)))
        })
        .collect()
}

// RandomState per-process SipHash key avoids pulling in `rand` (TASK-2.1.3).
pub fn random_pick() -> impl FnMut(usize) -> usize {
    use std::collections::hash_map::RandomState;
    use std::hash::BuildHasher;
    let state = RandomState::new();
    let mut counter: u64 = 0;
    move |n: usize| {
        if n == 0 {
            return 0;
        }
        counter = counter.wrapping_add(1);
        (state.hash_one(counter) as usize) % n
    }
}

pub fn number_keys(visible: &[(i64, bool)]) -> Vec<(i64, u8)> {
    visible
        .iter()
        .filter(|&&(_, pinned)| !pinned)
        .take(9)
        .enumerate()
        .map(|(idx, &(id, _))| (id, (idx + 1) as u8))
        .collect()
}

/// Maccy's `PinOrder` mutations (`PinManager.swift:5-49`; PROJECT-PLAN §5.5).
pub struct PinOrder;

impl PinOrder {
    pub fn from_letters<S: AsRef<str>>(letters: &[S]) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for letter in letters {
            let s = letter.as_ref();
            if !s.is_empty() && !out.iter().any(|existing| existing == s) {
                out.push(s.to_string());
            }
        }
        out
    }

    pub fn append(order: &[String], letter: &str) -> Vec<String> {
        let mut out = order.to_vec();
        if !letter.is_empty() && !out.iter().any(|existing| existing == letter) {
            out.push(letter.to_string());
        }
        out
    }

    pub fn remove_if_unheld<S: AsRef<str>>(
        order: &[String],
        letter: &str,
        still_held: &[S],
    ) -> Vec<String> {
        if still_held.iter().any(|held| held.as_ref() == letter) {
            return order.to_vec();
        }
        order
            .iter()
            .filter(|existing| existing.as_str() != letter)
            .cloned()
            .collect()
    }

    pub fn replace(order: &[String], old: Option<&str>, new: &str) -> Vec<String> {
        if new.is_empty() {
            return order.to_vec();
        }
        let mut out: Vec<String> = order
            .iter()
            .filter(|existing| existing.as_str() != new)
            .cloned()
            .collect();
        let position = old
            .filter(|s| !s.is_empty())
            .and_then(|old_letter| out.iter().position(|existing| existing == old_letter));
        if let Some(idx) = position {
            out[idx] = new.to_string();
        } else {
            out.push(new.to_string());
        }
        out
    }
}

fn key(item: &OrderKey, sort_by: SortBy) -> i64 {
    match sort_by {
        SortBy::LastCopiedAt => item.last_copied_at,
        SortBy::FirstCopiedAt => item.first_copied_at,
        SortBy::NumberOfCopies => item.number_of_copies,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DEFAULT_RESERVED_SHORTCUTS, OrderKey, PinOrder, PinTo, SortBy, UnknownSetting, base_letter,
        display_order, free_letters, number_keys, order_pins, pin_alphabet, random_pick,
        repair_pin_order,
    };

    fn key(
        id: i64,
        pin: Option<&str>,
        first_copied_at: i64,
        last_copied_at: i64,
        copies: i64,
    ) -> OrderKey {
        OrderKey {
            id,
            pin: pin.map(str::to_string),
            first_copied_at,
            last_copied_at,
            number_of_copies: copies,
        }
    }

    fn items() -> Vec<OrderKey> {
        vec![
            key(1, None, 10, 100, 5),
            key(2, None, 20, 90, 9),
            key(3, None, 30, 80, 1),
            key(4, Some("b"), 1, 1, 1),
            key(5, Some("c"), 1, 1, 2),
            key(6, Some(""), 1, 1, 3),
        ]
    }

    #[test]
    fn display_order_covers_every_sort_field_and_pin_position() {
        let pin_order = ["c".to_string(), "b".to_string()];
        // last-copied-at desc: 1 (100), 2 (90), 3 (80)
        assert_eq!(
            display_order(&items(), &pin_order, SortBy::LastCopiedAt, PinTo::Top),
            vec![5, 4, 6, 1, 2, 3]
        );
        assert_eq!(
            display_order(&items(), &pin_order, SortBy::LastCopiedAt, PinTo::Bottom),
            vec![1, 2, 3, 5, 4, 6]
        );
        // first-copied-at desc: 3 (30), 2 (20), 1 (10)
        assert_eq!(
            display_order(&items(), &pin_order, SortBy::FirstCopiedAt, PinTo::Top),
            vec![5, 4, 6, 3, 2, 1]
        );
        assert_eq!(
            display_order(&items(), &pin_order, SortBy::FirstCopiedAt, PinTo::Bottom),
            vec![3, 2, 1, 5, 4, 6]
        );
        // number-of-copies desc: 2 (9), 1 (5), 3 (1)
        assert_eq!(
            display_order(&items(), &pin_order, SortBy::NumberOfCopies, PinTo::Top),
            vec![5, 4, 6, 2, 1, 3]
        );
        assert_eq!(
            display_order(&items(), &pin_order, SortBy::NumberOfCopies, PinTo::Bottom),
            vec![2, 1, 3, 5, 4, 6]
        );
    }

    #[test]
    fn ties_in_sort_order_break_by_newer_row_first() {
        for sort_by in [
            SortBy::LastCopiedAt,
            SortBy::FirstCopiedAt,
            SortBy::NumberOfCopies,
        ] {
            let tied = vec![
                key(7, None, 5, 5, 5),
                key(9, None, 5, 5, 5),
                key(8, None, 5, 5, 5),
            ];
            assert_eq!(
                display_order(&tied, &[], sort_by, PinTo::Top),
                vec![9, 8, 7],
                "{sort_by:?}"
            );
        }
    }

    #[test]
    fn order_pins_lists_pin_order_first_then_unlisted_by_id() {
        let pins = vec![
            key(2, Some("z"), 0, 0, 0),
            key(4, Some("b"), 0, 0, 0),
            key(5, Some("c"), 0, 0, 0),
            key(6, Some(""), 0, 0, 0),
        ];
        // listed letters in pin_order order; unlisted (including "") appended in id order
        assert_eq!(
            order_pins(&pins, &["c".to_string(), "b".to_string()]),
            vec![5, 4, 2, 6]
        );
        // a stale letter matches nothing and is skipped; a duplicate never lists an id twice
        assert_eq!(
            order_pins(&pins, &["q".to_string(), "b".to_string(), "b".to_string()]),
            vec![4, 2, 5, 6]
        );
    }

    #[test]
    fn repair_pin_order_drops_and_appends() {
        let held = [
            (7, "b".to_string()),
            (3, "c".to_string()),
            (9, "".to_string()),
        ];
        assert_eq!(
            repair_pin_order(
                &[
                    "z".to_string(),
                    "b".to_string(),
                    "b".to_string(),
                    "".to_string()
                ],
                &held
            ),
            vec!["b".to_string(), "c".to_string()]
        );
        assert_eq!(
            repair_pin_order(&["b".to_string()], &held),
            vec!["b".to_string(), "c".to_string()]
        );
        // no held letter is ever "" (display appends those unlisted), and a stale store empties
        assert_eq!(
            repair_pin_order(&[], &held),
            vec!["c".to_string(), "b".to_string()]
        );
        assert_eq!(
            repair_pin_order(&["b".to_string()], &[]),
            Vec::<String>::new()
        );
    }

    #[test]
    fn from_setting_maps_every_gsettings_string_and_rejects_unknown() {
        assert_eq!(
            SortBy::from_setting("last-copied-at"),
            Ok(SortBy::LastCopiedAt)
        );
        assert_eq!(
            SortBy::from_setting("first-copied-at"),
            Ok(SortBy::FirstCopiedAt)
        );
        assert_eq!(
            SortBy::from_setting("number-of-copies"),
            Ok(SortBy::NumberOfCopies)
        );
        assert_eq!(
            SortBy::from_setting("bogus"),
            Err(UnknownSetting("bogus".to_string()))
        );
        assert_eq!(PinTo::from_setting("top"), Ok(PinTo::Top));
        assert_eq!(PinTo::from_setting("bottom"), Ok(PinTo::Bottom));
        assert_eq!(
            PinTo::from_setting("middle"),
            Err(UnknownSetting("middle".to_string()))
        );
    }

    #[test]
    fn base_letter_and_pin_alphabet_and_free_letters_and_random_pick() {
        assert_eq!(base_letter("<Alt>p"), Some('p'));
        assert_eq!(base_letter("<Alt>BackSpace"), None);
        assert_eq!(base_letter("<Control>space"), None);
        assert_eq!(base_letter("<Primary><Shift>K"), Some('k'));
        assert_eq!(base_letter("F5"), None);
        assert_eq!(base_letter(""), None);
        assert_eq!(base_letter("<Alt"), None);

        let default_alpha = pin_alphabet(&DEFAULT_RESERVED_SHORTCUTS);
        assert_eq!(
            default_alpha.len(),
            28,
            "19 letters and Maccy 2.8.0's 9 symbols"
        );
        assert!(!default_alpha.contains(&'p'));
        assert!(!default_alpha.contains(&'e'), "Alt+E edits (TASK-2.3.4-R7)");

        let alt_k_alpha = pin_alphabet(&["<Alt>k", "<Alt>BackSpace", "<Control>space"]);
        assert_eq!(alt_k_alpha.len(), 28);
        assert_eq!(base_letter("<Alt>slash"), Some('/'));
        assert_eq!(base_letter("<Control>bracketleft"), Some('['));
        let alt_slash = pin_alphabet(&["<Alt>slash", "<Alt>BackSpace", "<Control>space"]);
        assert!(!alt_slash.contains(&'/') && alt_slash.contains(&'p'));

        // Maccy's `testSortedPinsPlacesLettersBeforeSymbols`: the free list keeps that order.
        let maccy: Vec<char> = free_letters(&default_alpha, &[] as &[&str])
            .into_iter()
            .filter(|c| ['/', 'c', '[', 'b', '-', '\\', 'y'].contains(c))
            .collect();
        assert_eq!(maccy, vec!['b', 'c', 'y', '-', '/', '[', '\\']);
        assert!(alt_k_alpha.contains(&'p'));
        assert!(!alt_k_alpha.contains(&'k'));
        assert!(!alt_k_alpha.contains(&'e'));

        let free = free_letters(&default_alpha, &["b", "c", ""]);
        assert_eq!(free.len(), 26);
        assert_eq!(free[0], 'd');

        let mut picker = random_pick();
        assert_eq!(picker(0), 0);
        assert!(picker(20) < 20);
    }

    #[test]
    fn number_keys_and_pin_order_edits() {
        let visible_top: Vec<(i64, bool)> = (1..=12).map(|id| (id, id <= 2)).collect();
        assert_eq!(
            number_keys(&visible_top),
            vec![
                (3, 1),
                (4, 2),
                (5, 3),
                (6, 4),
                (7, 5),
                (8, 6),
                (9, 7),
                (10, 8),
                (11, 9)
            ]
        );

        let order = PinOrder::from_letters(&["b", "", "c", "b"]);
        assert_eq!(order, vec!["b".to_string(), "c".to_string()]);
        assert_eq!(PinOrder::append(&order, ""), order);
        assert_eq!(PinOrder::append(&order, "b"), order);
        let order = PinOrder::append(&order, "d");
        assert_eq!(order, vec!["b", "c", "d"]);
        assert_eq!(PinOrder::remove_if_unheld(&order, "c", &["c"]), order);
        assert_eq!(
            PinOrder::remove_if_unheld(&order, "c", &["b"]),
            vec!["b".to_string(), "d".to_string()]
        );
        assert_eq!(PinOrder::replace(&order, Some("c"), ""), order);
        assert_eq!(
            PinOrder::replace(&order, Some("c"), "k"),
            vec!["b".to_string(), "k".to_string(), "d".to_string()]
        );
        assert_eq!(
            PinOrder::replace(&order, Some(""), "m"),
            vec![
                "b".to_string(),
                "c".to_string(),
                "d".to_string(),
                "m".to_string()
            ]
        );
    }
}
