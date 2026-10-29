//! The pure key table and shortcut cycle/toggle state machine (TASK-2.3.3; PROJECT-PLAN §5.10).

use coppy_core::select::Modifiers;
use gtk4::gdk;

/// Key actions produced by the pure classification function.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyAction {
    NextItem,
    PreviousItem,
    FirstItem,
    LastItem,
    SelectCurrent {
        modifiers: Modifiers,
    },
    Close,
    DeleteItem,
    PinItem,
    TogglePreview,
    /// The preview's *Edit*, Alt+E (TASK-2.3.4-R7).
    EditItem,
    /// Alt+Shift+Up/Down: the selected pin one place up or down (TASK-2.3.2-R8).
    MovePinUp,
    MovePinDown,
    /// The preview's *Copy text*, Ctrl+Alt+C (TASK-2.3.4-R7).
    CopyExtractedText,
    Clear,
    ClearAll,
    Preferences,
    Quit,
    SelectItemKey {
        key: char,
        modifiers: Modifiers,
    },
    Proceed,
}

/// Configuration for keys and configurable shortcuts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyConfig {
    pub pin_shortcut: Option<(gdk::Key, gdk::ModifierType)>,
    pub delete_shortcut: Option<(gdk::Key, gdk::ModifierType)>,
    pub toggle_preview_shortcut: Option<(gdk::Key, gdk::ModifierType)>,
    pub paste_by_default: bool,
}

fn parse_accel(accel: &str) -> Option<(gdk::Key, gdk::ModifierType)> {
    if gtk4::is_initialized() {
        return gtk4::accelerator_parse(accel);
    }
    let mut mods = gdk::ModifierType::empty();
    let mut rest = accel.trim();
    while rest.starts_with('<') {
        let end = rest.find('>')?;
        let mod_name = &rest[1..end];
        match mod_name.to_ascii_lowercase().as_str() {
            "ctrl" | "control" | "primary" => mods |= gdk::ModifierType::CONTROL_MASK,
            "alt" | "mod1" => mods |= gdk::ModifierType::ALT_MASK,
            "shift" => mods |= gdk::ModifierType::SHIFT_MASK,
            "super" | "mod4" => mods |= gdk::ModifierType::SUPER_MASK,
            _ => {}
        }
        rest = &rest[end + 1..];
    }
    let key_name = rest.trim();
    if key_name.is_empty() {
        return None;
    }
    let key = gdk::Key::from_name(key_name)?;
    Some((key, mods))
}

impl Default for KeyConfig {
    fn default() -> Self {
        Self {
            pin_shortcut: parse_accel("<Alt>p"),
            delete_shortcut: parse_accel("<Alt>BackSpace"),
            toggle_preview_shortcut: parse_accel("<Control>space"),
            paste_by_default: false,
        }
    }
}

impl KeyConfig {
    pub fn new(
        pin_shortcut_str: &str,
        delete_shortcut_str: &str,
        preview_shortcut_str: &str,
        paste_by_default: bool,
    ) -> Self {
        Self {
            pin_shortcut: parse_accel(pin_shortcut_str),
            delete_shortcut: parse_accel(delete_shortcut_str),
            toggle_preview_shortcut: parse_accel(preview_shortcut_str),
            paste_by_default,
        }
    }
}

fn normalize_keyval(keyval: gdk::Key) -> gdk::Key {
    let lower = keyval.to_lower();
    if lower == gdk::Key::VoidSymbol {
        keyval
    } else {
        lower
    }
}

fn matches_accel(
    accel: Option<(gdk::Key, gdk::ModifierType)>,
    keyval: gdk::Key,
    mods: gdk::ModifierType,
) -> bool {
    let Some((accel_key, accel_mods)) = accel else {
        return false;
    };
    let clean_accel_mods = accel_mods
        & (gdk::ModifierType::CONTROL_MASK
            | gdk::ModifierType::ALT_MASK
            | gdk::ModifierType::SHIFT_MASK);
    let clean_mods = mods
        & (gdk::ModifierType::CONTROL_MASK
            | gdk::ModifierType::ALT_MASK
            | gdk::ModifierType::SHIFT_MASK);

    normalize_keyval(accel_key) == normalize_keyval(keyval) && clean_accel_mods == clean_mods
}

/// Classifies a key press into a [`KeyAction`] purely from keyval, modifiers, config and composing state.
pub fn classify_key(
    keyval: gdk::Key,
    modifiers: gdk::ModifierType,
    config: &KeyConfig,
    is_composing: bool,
) -> KeyAction {
    if is_composing {
        return KeyAction::Proceed;
    }

    let clean_mods = modifiers
        & (gdk::ModifierType::CONTROL_MASK
            | gdk::ModifierType::ALT_MASK
            | gdk::ModifierType::SHIFT_MASK);
    let ctrl = clean_mods.contains(gdk::ModifierType::CONTROL_MASK);
    let alt = clean_mods.contains(gdk::ModifierType::ALT_MASK);
    let shift = clean_mods.contains(gdk::ModifierType::SHIFT_MASK);
    let select_mods = Modifiers { ctrl, alt, shift };

    // Escape closes immediately before GtkSearchEntry can consume it (TASK-2.3.3)
    if keyval == gdk::Key::Escape {
        return KeyAction::Close;
    }

    // Return and keypad Enter select with current modifiers
    if keyval == gdk::Key::Return || keyval == gdk::Key::KP_Enter {
        return KeyAction::SelectCurrent {
            modifiers: select_mods,
        };
    }

    // Navigation keys
    // Alt+Shift+arrows move a pin; Alt+arrows and Shift+arrows keep their meaning (§5.10).
    if alt && shift && !ctrl {
        if keyval == gdk::Key::Up {
            return KeyAction::MovePinUp;
        }
        if keyval == gdk::Key::Down {
            return KeyAction::MovePinDown;
        }
    }
    if keyval == gdk::Key::Down {
        if ctrl || alt {
            return KeyAction::LastItem;
        }
        return KeyAction::NextItem;
    }
    if keyval == gdk::Key::Up {
        if ctrl || alt {
            return KeyAction::FirstItem;
        }
        return KeyAction::PreviousItem;
    }
    if keyval == gdk::Key::Page_Down {
        return KeyAction::LastItem;
    }
    if keyval == gdk::Key::Page_Up {
        return KeyAction::FirstItem;
    }
    if keyval == gdk::Key::End {
        if ctrl {
            return KeyAction::LastItem;
        }
        return KeyAction::Proceed;
    }
    if keyval == gdk::Key::Home {
        if ctrl {
            return KeyAction::FirstItem;
        }
        return KeyAction::Proceed;
    }

    // Clear and Clear all (Ctrl+Alt+BackSpace / Ctrl+Alt+Shift+BackSpace)
    if keyval == gdk::Key::BackSpace && ctrl && alt {
        if shift {
            return KeyAction::ClearAll;
        }
        return KeyAction::Clear;
    }

    // Ctrl+Alt+⟨letter⟩ is no select chord, so Copy text takes one (TASK-2.3.4-R7).
    if ctrl && alt && !shift && (keyval == gdk::Key::c || keyval == gdk::Key::C) {
        return KeyAction::CopyExtractedText;
    }

    // Preferences (Ctrl+,)
    if ctrl && !alt && !shift && keyval == gdk::Key::comma {
        return KeyAction::Preferences;
    }

    // Quit (Ctrl+Q)
    if ctrl && !alt && !shift && (keyval == gdk::Key::q || keyval == gdk::Key::Q) {
        return KeyAction::Quit;
    }

    // Configurable shortcuts check before item shortcuts so e.g. <Alt>b captures PinItem
    if matches_accel(config.pin_shortcut, keyval, modifiers) {
        return KeyAction::PinItem;
    }
    if matches_accel(config.delete_shortcut, keyval, modifiers) {
        return KeyAction::DeleteItem;
    }
    if matches_accel(config.toggle_preview_shortcut, keyval, modifiers) {
        return KeyAction::TogglePreview;
    }
    if matches_accel(
        parse_accel(coppy_core::order::EDIT_ITEM_SHORTCUT),
        keyval,
        modifiers,
    ) {
        return KeyAction::EditItem;
    }

    // Item shortcuts: Ctrl+<key>, Alt+<key>, Alt+Shift+<key>, or Ctrl+Shift+<key> (when paste_by_default)
    let is_item_mod = (ctrl && !alt && !shift)
        || (!ctrl && alt && !shift)
        || (!ctrl && alt && shift)
        || (ctrl && !alt && shift && config.paste_by_default);

    if is_item_mod {
        if let Some(ch) = keyval.to_unicode() {
            if (ch.is_ascii_digit() && ch != '0')
                || ch.is_ascii_alphabetic()
                || coppy_core::order::PIN_SYMBOLS.contains(&ch)
            {
                return KeyAction::SelectItemKey {
                    key: ch.to_ascii_lowercase(),
                    modifiers: select_mods,
                };
            }
        }
    }

    KeyAction::Proceed
}

/// Mode of shortcut activation while the popup is visible.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortcutMode {
    /// Opened with Alt held, no second press yet.
    OpenedWithAlt,
    /// Second press occurred with Alt still held; releasing Alt will select current.
    Cycle,
    /// Standard toggle mode: shortcut press closes, Alt release does nothing.
    Toggle,
}

/// Outcome of shortcut activation or modifier release.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CycleOutcome {
    NextWithWrap,
    Close,
    SelectCurrent,
    None,
}

/// State machine for Alt+V cycle vs toggle mode (PROJECT-PLAN §5.10, topics/maccy-parity.md).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutCycleMachine {
    mode: ShortcutMode,
    /// Until the user acts, the latest Alt state the seat reports wins: an early read before the
    /// keyboard's enter must not lock the mode (Phase-2.3 review R-01).
    opening: bool,
}

impl ShortcutCycleMachine {
    pub fn new(alt_held_at_open: bool) -> Self {
        Self {
            mode: if alt_held_at_open {
                ShortcutMode::OpenedWithAlt
            } else {
                ShortcutMode::Toggle
            },
            opening: alt_held_at_open,
        }
    }

    pub fn for_toggle_popup() -> Self {
        Self {
            mode: ShortcutMode::Toggle,
            opening: false,
        }
    }

    #[allow(dead_code)]
    pub fn mode(&self) -> ShortcutMode {
        self.mode
    }

    pub fn on_shortcut_activated(&mut self) -> CycleOutcome {
        self.opening = false;
        match self.mode {
            ShortcutMode::OpenedWithAlt | ShortcutMode::Cycle => {
                self.mode = ShortcutMode::Cycle;
                CycleOutcome::NextWithWrap
            }
            ShortcutMode::Toggle => CycleOutcome::Close,
        }
    }

    /// Settles an opening against the keyboard's real Alt state, read once the popup has
    /// focus: a shortcut tapped and released before focus arrived is toggle mode
    /// (Maccy `Popup.swift:6-16`; TASK-2.3.3-R2).
    pub fn settle_opening(&mut self, alt_down: bool) {
        if self.opening {
            self.mode = if alt_down {
                ShortcutMode::OpenedWithAlt
            } else {
                ShortcutMode::Toggle
            };
        }
    }

    pub fn on_key_pressed(&mut self) {
        self.opening = false;
    }

    pub fn on_alt_released(&mut self) -> CycleOutcome {
        self.opening = false;
        match self.mode {
            ShortcutMode::OpenedWithAlt => {
                self.mode = ShortcutMode::Toggle;
                CycleOutcome::None
            }
            ShortcutMode::Cycle => {
                self.mode = ShortcutMode::Toggle;
                CycleOutcome::SelectCurrent
            }
            ShortcutMode::Toggle => CycleOutcome::None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_table_rows_default_bindings() {
        let config = KeyConfig::default();

        // Down / Up
        assert_eq!(
            classify_key(gdk::Key::Down, gdk::ModifierType::empty(), &config, false),
            KeyAction::NextItem
        );
        assert_eq!(
            classify_key(
                gdk::Key::Down,
                gdk::ModifierType::SHIFT_MASK,
                &config,
                false
            ),
            KeyAction::NextItem
        );
        assert_eq!(
            classify_key(gdk::Key::Up, gdk::ModifierType::empty(), &config, false),
            KeyAction::PreviousItem
        );
        assert_eq!(
            classify_key(gdk::Key::Up, gdk::ModifierType::SHIFT_MASK, &config, false),
            KeyAction::PreviousItem
        );

        // Last item
        assert_eq!(
            classify_key(
                gdk::Key::Down,
                gdk::ModifierType::CONTROL_MASK,
                &config,
                false
            ),
            KeyAction::LastItem
        );
        assert_eq!(
            classify_key(gdk::Key::Down, gdk::ModifierType::ALT_MASK, &config, false),
            KeyAction::LastItem
        );
        assert_eq!(
            classify_key(
                gdk::Key::Page_Down,
                gdk::ModifierType::empty(),
                &config,
                false
            ),
            KeyAction::LastItem
        );
        assert_eq!(
            classify_key(
                gdk::Key::End,
                gdk::ModifierType::CONTROL_MASK,
                &config,
                false
            ),
            KeyAction::LastItem
        );

        // First item
        assert_eq!(
            classify_key(
                gdk::Key::Up,
                gdk::ModifierType::CONTROL_MASK,
                &config,
                false
            ),
            KeyAction::FirstItem
        );
        assert_eq!(
            classify_key(gdk::Key::Up, gdk::ModifierType::ALT_MASK, &config, false),
            KeyAction::FirstItem
        );
        assert_eq!(
            classify_key(
                gdk::Key::Page_Up,
                gdk::ModifierType::empty(),
                &config,
                false
            ),
            KeyAction::FirstItem
        );
        assert_eq!(
            classify_key(
                gdk::Key::Home,
                gdk::ModifierType::CONTROL_MASK,
                &config,
                false
            ),
            KeyAction::FirstItem
        );

        // Return / KP_Enter
        assert_eq!(
            classify_key(gdk::Key::Return, gdk::ModifierType::empty(), &config, false),
            KeyAction::SelectCurrent {
                modifiers: Modifiers::default()
            }
        );
        assert_eq!(
            classify_key(
                gdk::Key::Return,
                gdk::ModifierType::ALT_MASK,
                &config,
                false
            ),
            KeyAction::SelectCurrent {
                modifiers: Modifiers {
                    ctrl: false,
                    alt: true,
                    shift: false
                }
            }
        );
        assert_eq!(
            classify_key(
                gdk::Key::KP_Enter,
                gdk::ModifierType::empty(),
                &config,
                false
            ),
            KeyAction::SelectCurrent {
                modifiers: Modifiers::default()
            }
        );

        // Escape
        assert_eq!(
            classify_key(gdk::Key::Escape, gdk::ModifierType::empty(), &config, false),
            KeyAction::Close
        );

        // Delete shortcut (<Alt>BackSpace)
        assert_eq!(
            classify_key(
                gdk::Key::BackSpace,
                gdk::ModifierType::ALT_MASK,
                &config,
                false
            ),
            KeyAction::DeleteItem
        );

        // Pin shortcut (<Alt>p)
        assert_eq!(
            classify_key(gdk::Key::p, gdk::ModifierType::ALT_MASK, &config, false),
            KeyAction::PinItem
        );

        // Toggle preview (<Control>space)
        assert_eq!(
            classify_key(
                gdk::Key::space,
                gdk::ModifierType::CONTROL_MASK,
                &config,
                false
            ),
            KeyAction::TogglePreview
        );

        // Clear and Clear all
        assert_eq!(
            classify_key(
                gdk::Key::BackSpace,
                gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK,
                &config,
                false
            ),
            KeyAction::Clear
        );
        assert_eq!(
            classify_key(
                gdk::Key::BackSpace,
                gdk::ModifierType::CONTROL_MASK
                    | gdk::ModifierType::ALT_MASK
                    | gdk::ModifierType::SHIFT_MASK,
                &config,
                false
            ),
            KeyAction::ClearAll
        );

        // Preferences (Ctrl+,)
        assert_eq!(
            classify_key(
                gdk::Key::comma,
                gdk::ModifierType::CONTROL_MASK,
                &config,
                false
            ),
            KeyAction::Preferences
        );

        // Quit (Ctrl+Q)
        assert_eq!(
            classify_key(gdk::Key::q, gdk::ModifierType::CONTROL_MASK, &config, false),
            KeyAction::Quit
        );
        assert_eq!(
            classify_key(gdk::Key::Q, gdk::ModifierType::CONTROL_MASK, &config, false),
            KeyAction::Quit
        );
    }

    #[test]
    fn test_edit_and_copy_text_keys_leave_the_select_chords_alone() {
        let config = KeyConfig::default();
        let key = |keyval, mods| classify_key(keyval, mods, &config, false);
        let alt = gdk::ModifierType::ALT_MASK;
        let ctrl = gdk::ModifierType::CONTROL_MASK;
        let shift = gdk::ModifierType::SHIFT_MASK;
        let select = |key, ctrl, alt, shift| KeyAction::SelectItemKey {
            key,
            modifiers: Modifiers { ctrl, alt, shift },
        };
        assert_eq!(key(gdk::Key::e, alt), KeyAction::EditItem);
        assert_eq!(key(gdk::Key::e, ctrl), select('e', true, false, false));
        assert_eq!(
            key(gdk::Key::E, alt | shift),
            select('e', false, true, true)
        );
        assert_eq!(key(gdk::Key::c, ctrl | alt), KeyAction::CopyExtractedText);
        assert_eq!(key(gdk::Key::c, ctrl), select('c', true, false, false));
        assert_eq!(key(gdk::Key::c, alt), select('c', false, true, false));
        assert_eq!(
            key(gdk::Key::C, alt | shift),
            select('c', false, true, true)
        );
        assert_eq!(key(gdk::Key::BackSpace, ctrl | alt), KeyAction::Clear);
    }

    #[test]
    fn test_alt_shift_arrows_move_a_pin_and_leave_the_other_arrows() {
        let config = KeyConfig::default();
        let key = |keyval, mods| classify_key(keyval, mods, &config, false);
        let alt = gdk::ModifierType::ALT_MASK;
        let shift = gdk::ModifierType::SHIFT_MASK;
        let ctrl = gdk::ModifierType::CONTROL_MASK;
        assert_eq!(key(gdk::Key::Up, alt | shift), KeyAction::MovePinUp);
        assert_eq!(key(gdk::Key::Down, alt | shift), KeyAction::MovePinDown);
        assert_eq!(key(gdk::Key::Up, alt), KeyAction::FirstItem);
        assert_eq!(key(gdk::Key::Down, alt), KeyAction::LastItem);
        assert_eq!(key(gdk::Key::Up, shift), KeyAction::PreviousItem);
        assert_eq!(key(gdk::Key::Down, ctrl | alt | shift), KeyAction::LastItem);
    }

    #[test]
    fn test_symbol_pin_keys_select_like_letters() {
        let config = KeyConfig::default();
        let key = |keyval, mods| classify_key(keyval, mods, &config, false);
        let alt = gdk::ModifierType::ALT_MASK;
        let ctrl = gdk::ModifierType::CONTROL_MASK;
        let shift = gdk::ModifierType::SHIFT_MASK;
        let select = |key, ctrl, alt, shift| KeyAction::SelectItemKey {
            key,
            modifiers: Modifiers { ctrl, alt, shift },
        };
        assert_eq!(
            key(gdk::Key::bracketleft, ctrl),
            select('[', true, false, false)
        );
        assert_eq!(key(gdk::Key::slash, alt), select('/', false, true, false));
        assert_eq!(
            key(gdk::Key::period, alt | shift),
            select('.', false, true, true)
        );
        assert_eq!(
            key(gdk::Key::backslash, ctrl),
            select('\\', true, false, false)
        );
        // `,` and `` ` `` stay Maccy's reserved keys: Ctrl+, is Preferences.
        assert_eq!(key(gdk::Key::comma, ctrl), KeyAction::Preferences);
        assert_eq!(key(gdk::Key::grave, alt), KeyAction::Proceed);
    }

    #[test]
    fn test_custom_pin_shortcut_moves_pin_and_frees_p() {
        let config = KeyConfig::new("<Alt>b", "<Alt>BackSpace", "<Control>space", false);

        // Alt+B is now PinItem
        assert_eq!(
            classify_key(gdk::Key::b, gdk::ModifierType::ALT_MASK, &config, false),
            KeyAction::PinItem
        );

        // Alt+P is now an item shortcut for pin 'p'
        assert_eq!(
            classify_key(gdk::Key::p, gdk::ModifierType::ALT_MASK, &config, false),
            KeyAction::SelectItemKey {
                key: 'p',
                modifiers: Modifiers {
                    ctrl: false,
                    alt: true,
                    shift: false
                }
            }
        );
    }

    #[test]
    fn test_ctrl_shift_key_item_shortcut_only_with_paste_by_default() {
        let config_off = KeyConfig::default();
        let config_on = KeyConfig::new("<Alt>p", "<Alt>BackSpace", "<Control>space", true);

        let mods = gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SHIFT_MASK;

        // When paste_by_default is false, Ctrl+Shift+1 proceeds
        assert_eq!(
            classify_key(gdk::Key::_1, mods, &config_off, false),
            KeyAction::Proceed
        );

        // When paste_by_default is true, Ctrl+Shift+1 is an item shortcut
        assert_eq!(
            classify_key(gdk::Key::_1, mods, &config_on, false),
            KeyAction::SelectItemKey {
                key: '1',
                modifiers: Modifiers {
                    ctrl: true,
                    alt: false,
                    shift: true
                }
            }
        );
    }

    #[test]
    fn test_alt_shift_upper_resolves_to_lowercase() {
        let config = KeyConfig::default();
        let mods = gdk::ModifierType::ALT_MASK | gdk::ModifierType::SHIFT_MASK;

        // Alt+Shift+B arrives as keyval 'B' -> resolves to 'b'
        assert_eq!(
            classify_key(gdk::Key::B, mods, &config, false),
            KeyAction::SelectItemKey {
                key: 'b',
                modifiers: Modifiers {
                    ctrl: false,
                    alt: true,
                    shift: true
                }
            }
        );
    }

    #[test]
    fn test_unconsumed_keys_proceed() {
        let config = KeyConfig::default();

        // Plain Home / End
        assert_eq!(
            classify_key(gdk::Key::Home, gdk::ModifierType::empty(), &config, false),
            KeyAction::Proceed
        );
        assert_eq!(
            classify_key(gdk::Key::End, gdk::ModifierType::empty(), &config, false),
            KeyAction::Proceed
        );

        // Arrows Left / Right
        assert_eq!(
            classify_key(gdk::Key::Left, gdk::ModifierType::empty(), &config, false),
            KeyAction::Proceed
        );
        assert_eq!(
            classify_key(gdk::Key::Right, gdk::ModifierType::empty(), &config, false),
            KeyAction::Proceed
        );

        // BackSpace without Alt
        assert_eq!(
            classify_key(
                gdk::Key::BackSpace,
                gdk::ModifierType::empty(),
                &config,
                false
            ),
            KeyAction::Proceed
        );

        // Printable characters
        assert_eq!(
            classify_key(gdk::Key::a, gdk::ModifierType::empty(), &config, false),
            KeyAction::Proceed
        );
        assert_eq!(
            classify_key(gdk::Key::z, gdk::ModifierType::empty(), &config, false),
            KeyAction::Proceed
        );
        assert_eq!(
            classify_key(gdk::Key::space, gdk::ModifierType::empty(), &config, false),
            KeyAction::Proceed
        );
    }

    #[test]
    fn test_composing_flag_makes_every_key_proceed() {
        let config = KeyConfig::default();

        // Even Escape, Return, Down, etc. proceed when composing
        assert_eq!(
            classify_key(gdk::Key::Escape, gdk::ModifierType::empty(), &config, true),
            KeyAction::Proceed
        );
        assert_eq!(
            classify_key(gdk::Key::Return, gdk::ModifierType::empty(), &config, true),
            KeyAction::Proceed
        );
        assert_eq!(
            classify_key(gdk::Key::Down, gdk::ModifierType::empty(), &config, true),
            KeyAction::Proceed
        );
        assert_eq!(
            classify_key(
                gdk::Key::BackSpace,
                gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK,
                &config,
                true
            ),
            KeyAction::Proceed
        );
    }

    #[test]
    fn test_cycle_toggle_state_machine() {
        // Case 1: opened-with-Alt -> press -> NextWithWrap -> release -> SelectCurrent
        let mut sm = ShortcutCycleMachine::new(true);
        assert_eq!(sm.mode(), ShortcutMode::OpenedWithAlt);

        // Second press while Alt held -> transitions to cycle mode and next with wrap
        assert_eq!(sm.on_shortcut_activated(), CycleOutcome::NextWithWrap);
        assert_eq!(sm.mode(), ShortcutMode::Cycle);

        // Releasing Alt in cycle mode -> select current and transition to toggle mode
        assert_eq!(sm.on_alt_released(), CycleOutcome::SelectCurrent);
        assert_eq!(sm.mode(), ShortcutMode::Toggle);

        // Releasing Alt again in toggle mode -> none
        assert_eq!(sm.on_alt_released(), CycleOutcome::None);

        // Subsequent press in toggle mode -> close
        assert_eq!(sm.on_shortcut_activated(), CycleOutcome::Close);

        // Case 2: opened-with-Alt -> release before second press -> None, then press -> Close
        let mut sm2 = ShortcutCycleMachine::new(true);
        assert_eq!(sm2.mode(), ShortcutMode::OpenedWithAlt);
        assert_eq!(sm2.on_alt_released(), CycleOutcome::None);
        assert_eq!(sm2.mode(), ShortcutMode::Toggle);
        assert_eq!(sm2.on_shortcut_activated(), CycleOutcome::Close);

        // Case 3: TogglePopup opening -> toggle mode
        let mut sm_toggle = ShortcutCycleMachine::for_toggle_popup();
        assert_eq!(sm_toggle.mode(), ShortcutMode::Toggle);
        assert_eq!(sm_toggle.on_shortcut_activated(), CycleOutcome::Close);
    }

    #[test]
    fn settle_opening_follows_the_real_alt_state() {
        let mut held = ShortcutCycleMachine::new(true);
        held.settle_opening(true);
        assert_eq!(held.on_shortcut_activated(), CycleOutcome::NextWithWrap);
        assert_eq!(held.on_alt_released(), CycleOutcome::SelectCurrent);

        let mut tapped = ShortcutCycleMachine::new(true);
        tapped.settle_opening(false);
        assert_eq!(tapped.on_shortcut_activated(), CycleOutcome::Close);

        let mut cycling = ShortcutCycleMachine::new(true);
        assert_eq!(cycling.on_shortcut_activated(), CycleOutcome::NextWithWrap);
        cycling.settle_opening(false);
        assert_eq!(cycling.on_alt_released(), CycleOutcome::SelectCurrent);

        // R-01: an early read (no keyboard focus yet) says Alt is up, the enter then says down.
        let mut early = ShortcutCycleMachine::new(true);
        early.settle_opening(false);
        early.settle_opening(true);
        assert_eq!(early.on_shortcut_activated(), CycleOutcome::NextWithWrap);

        // The Alt release of Alt+V went to the shell; the user's later Alt press must not re-arm
        // cycling (seen live 2026-10-21: the `modifiers` signal follows the Alt key event).
        let mut later = ShortcutCycleMachine::new(true);
        later.settle_opening(false);
        later.on_key_pressed();
        later.settle_opening(true);
        assert_eq!(later.on_shortcut_activated(), CycleOutcome::Close);

        // A real Alt release ends the opening: pressing Alt again does not re-arm cycling.
        let mut released = ShortcutCycleMachine::new(true);
        assert_eq!(released.on_alt_released(), CycleOutcome::None);
        released.settle_opening(true);
        assert_eq!(released.on_shortcut_activated(), CycleOutcome::Close);
    }
}
