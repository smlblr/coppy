//! The popup shortcut on KDE (TASK-5.2.3): KGlobalAccel holds it under a Qt key, the app's rows speak GTK
//! accelerators. The calls are `coppy_desktop::kde::shortcut`'s.

use std::cell::Cell;
use std::rc::Rc;

use coppy_desktop::kde::shortcut;
use gtk4::gdk::{self, Key, ModifierType};
use gtk4::glib::prelude::ToValue;
use tracing::warn;

use super::{Holder, Scan};
use crate::shortcut_row::ShortcutActions;

/// What `coppy.js` registers.
const DEFAULT: &str = "<Alt>v";

const SHIFT: i32 = 0x0200_0000;
const MODIFIERS: [(ModifierType, i32, &str); 4] = [
    (ModifierType::CONTROL_MASK, 0x0400_0000, "<Control>"),
    (ModifierType::ALT_MASK, 0x0800_0000, "<Alt>"),
    (ModifierType::SUPER_MASK, 0x1000_0000, "<Super>"),
    (ModifierType::SHIFT_MASK, SHIFT, "<Shift>"),
];
const MODIFIER_BITS: i32 = 0x7E00_0000;
const QT_F1: i32 = 0x0100_0030;
/// `Qt::Key` of the keys that type nothing.
const NAMED: [(Key, i32); 19] = [
    (Key::Escape, 0x0100_0000),
    (Key::Tab, 0x0100_0001),
    (Key::BackSpace, 0x0100_0003),
    (Key::Return, 0x0100_0004),
    (Key::Insert, 0x0100_0006),
    (Key::Delete, 0x0100_0007),
    (Key::Pause, 0x0100_0008),
    (Key::Print, 0x0100_0009),
    (Key::Home, 0x0100_0010),
    (Key::End, 0x0100_0011),
    (Key::Left, 0x0100_0012),
    (Key::Up, 0x0100_0013),
    (Key::Right, 0x0100_0014),
    (Key::Down, 0x0100_0015),
    (Key::Page_Up, 0x0100_0016),
    (Key::Page_Down, 0x0100_0017),
    (Key::Scroll_Lock, 0x0100_0026),
    (Key::Menu, 0x0100_0055),
    (Key::Help, 0x0100_0058),
];

/// The Qt key of an accelerator; `None` when Qt has none for it. The keypad is refused: Qt tells its keys
/// apart by a modifier KGlobalAccel does not match.
pub fn to_qt(accelerator: &str) -> Option<i32> {
    let (key, held) = super::parse(accelerator)?;
    let mut modifiers = 0;
    let mut left = held;
    for (mask, bit, _) in MODIFIERS {
        if held.contains(mask) {
            modifiers |= bit;
            left.remove(mask);
        }
    }
    let name = key.name()?;
    if !left.is_empty() || name.starts_with("KP_") {
        return None;
    }
    if let Some((_, code)) = NAMED.iter().find(|(named, _)| *named == key) {
        return Some(modifiers | code);
    }
    if let Some(number) = name.strip_prefix('F').and_then(|n| n.parse::<i32>().ok()) {
        return (1..=35)
            .contains(&number)
            .then(|| modifiers | (QT_F1 + number - 1));
    }
    let typed = key.to_unicode().filter(|c| !c.is_control())?;
    // Shift that turned 1 into ! is spent: KWin matches Alt+!, not Alt+Shift+!.
    if !typed.is_alphabetic() && typed != ' ' {
        modifiers &= !SHIFT;
    }
    let mut upper = typed.to_uppercase();
    let code = match (upper.next(), upper.next()) {
        (Some(one), None) => one,
        _ => typed,
    };
    Some(modifiers | i32::try_from(u32::from(code)).ok()?)
}

/// The accelerator of a Qt key; `None` for one GTK has no name for.
pub fn from_qt(key: i32) -> Option<String> {
    let code = key & !MODIFIER_BITS;
    let named = NAMED
        .iter()
        .find(|(_, qt)| *qt == code)
        .map(|(key, _)| *key);
    let name = match named {
        Some(key) => key.name()?.to_string(),
        None if (QT_F1..QT_F1 + 35).contains(&code) => format!("F{}", code - QT_F1 + 1),
        None => {
            let typed = char::from_u32(u32::try_from(code).ok()?).filter(|c| !c.is_control())?;
            let mut lower = typed.to_lowercase();
            let typed = match (lower.next(), lower.next()) {
                (Some(one), None) => one,
                _ => typed,
            };
            // Latin-1 keysyms are their code points; the lookup of the rest needs a running GDK.
            let keyval = match u32::from(typed) {
                latin @ 0..=0xFF => latin,
                other => gdk::unicode_to_keyval(other),
            };
            keyval.to_value().get::<Key>().ok()?.name()?.to_string()
        }
    };
    let modifiers: String = MODIFIERS
        .iter()
        .filter(|(_, bit, _)| key & bit != 0)
        .map(|(_, _, text)| *text)
        .collect();
    Some(modifiers + &name)
}

async fn held(bus: &zbus::Connection, key: i32) -> zbus::Result<Vec<Holder>> {
    let accelerator = from_qt(key).unwrap_or_default();
    Ok(shortcut::holders(bus, key)
        .await?
        .into_iter()
        .map(|holder| Holder {
            schema_id: String::new(),
            key: String::new(),
            name: holder.name(),
            accelerators: vec![accelerator.clone()],
            path: None,
            schema_dir: None,
            global: Some((holder, key)),
        })
        .collect())
}

/// The live key and who else holds it. `refused` is a key the user just asked for and somebody holds:
/// the row then shows that key with its holder, as GNOME's does.
async fn scan(bus: &zbus::Connection, refused: Option<i32>) -> zbus::Result<Scan> {
    let Some(live) = shortcut::current(bus).await? else {
        return Ok(Scan::default());
    };
    // Without a key of its own Coppy lost the default to whoever had it first.
    for wanted in [refused, live.is_none().then(|| to_qt(DEFAULT)).flatten()] {
        let Some(wanted) = wanted else { continue };
        let holders = held(bus, wanted).await?;
        if !holders.is_empty() {
            return Ok(Scan {
                popup_shortcut: from_qt(wanted),
                holders,
            });
        }
    }
    let holders = match live {
        Some(key) => held(bus, key).await?,
        None => Vec::new(),
    };
    Ok(Scan {
        // Empty: registered, with no key or one GTK cannot name.
        popup_shortcut: Some(live.and_then(from_qt).unwrap_or_default()),
        holders,
    })
}

/// The rows' writes and scan through KGlobalAccel.
pub fn actions(bus: &zbus::Connection) -> ShortcutActions {
    let refused = Rc::new(Cell::new(None));
    let written = |what: &'static str, outcome: zbus::Result<bool>| {
        outcome.unwrap_or_else(|error| {
            warn!("kde: {what}: {error}");
            false
        })
    };
    ShortcutActions {
        use_offered: {
            let (bus, refused) = (bus.clone(), refused.clone());
            Rc::new(move |accelerator| {
                let (bus, refused, key) = (bus.clone(), refused.clone(), to_qt(accelerator));
                Box::pin(async move {
                    let Some(key) = key else {
                        return false;
                    };
                    let done = written("writing the shortcut", shortcut::set(&bus, key).await);
                    refused.set((!done).then_some(key));
                    done
                })
            })
        },
        take: {
            let bus = bus.clone();
            Rc::new(move |holder| {
                let (bus, global) = (bus.clone(), holder.global.clone());
                Box::pin(async move {
                    let Some((holder, key)) = global else {
                        return false;
                    };
                    let work = async {
                        shortcut::take(&bus, &holder, key).await?;
                        shortcut::set(&bus, key).await
                    };
                    // A second holder may still have the key: taking the first one was done all the same.
                    written("taking the shortcut", work.await.map(|_| true))
                })
            })
        },
        rescan: {
            let bus = bus.clone();
            Rc::new(move || {
                let (bus, refused) = (bus.clone(), refused.take());
                Box::pin(async move {
                    scan(&bus, refused).await.unwrap_or_else(|error| {
                        warn!("kde: reading the shortcut: {error}");
                        Scan::default()
                    })
                })
            })
        },
        accepts: Some(|accelerator| to_qt(accelerator).is_some()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accelerators_and_qt_keys_convert_both_ways() {
        for (accelerator, key) in [
            ("<Alt>v", 0x0800_0056),
            ("<Alt><Shift>v", 0x0A00_0056),
            ("<Control><Alt><Super><Shift>a", 0x1E00_0041),
            ("<Super>7", 0x1000_0037),
            ("<Alt>exclam", 0x0800_0021),
            ("<Control>period", 0x0400_002E),
            ("<Control>grave", 0x0400_0060),
            ("<Alt>odiaeresis", 0x0800_00D6),
            ("<Control><Shift>space", 0x0600_0020),
            ("<Super>F1", 0x1100_0030),
            ("<Control>F12", 0x0500_003B),
            ("<Control>Page_Up", 0x0500_0016),
            ("<Shift>Insert", 0x0300_0006),
            ("<Super>Print", 0x1100_0009),
        ] {
            assert_eq!(to_qt(accelerator), Some(key), "{accelerator}");
            let back = from_qt(key).unwrap_or_default();
            assert_eq!(
                crate::shortcuts::normalize(&back),
                crate::shortcuts::normalize(accelerator),
                "{accelerator} came back as {back}"
            );
        }
        assert_eq!(to_qt("<Alt>scedilla"), Some(0x0800_015E));
    }

    #[test]
    fn a_shift_spent_on_a_symbol_is_not_part_of_the_key() {
        assert_eq!(to_qt("<Alt><Shift>exclam"), to_qt("<Alt>exclam"));
        assert_ne!(to_qt("<Alt><Shift>v"), to_qt("<Alt>v"));
    }

    #[test]
    fn a_key_qt_has_no_counterpart_for_is_refused() {
        for accelerator in [
            "<Alt>KP_1",
            "<Alt>KP_Enter",
            "<Alt>XF86AudioPlay",
            "<Alt>dead_acute",
            "<Hyper>v",
            "<Meta>v",
            "<Alt>nonsense",
            "",
        ] {
            assert_eq!(to_qt(accelerator), None, "{accelerator}");
        }
    }
}
