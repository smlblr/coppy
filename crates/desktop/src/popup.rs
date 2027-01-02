//! The desktop-neutral popup contract: the typed shape of what the desktop backend delivers to
//! the popup, and the pure rules §5.8 defines for the paste key (TASK-2.2.3; PHASE-2.2-PLAN §4).
//!
//! Nothing here may name a zbus, zvariant or GLib type: the GTK side sees these types only, and
//! M5's KDE backend implements the same trait with layer-shell and fake-input (CONSTITUTION §14).

use std::collections::HashMap;

use futures_lite::Stream;

use crate::placement::Edges;

/// The extension's focus token: a fresh non-zero `u32` per press; `0` means "no target"
/// (API-CONTRACT §ShortcutActivated).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FocusToken(pub u32);

/// The window a press happened in, with the terminal answer the extension gave at that moment
/// (`ShortcutActivated` carries the identity; `TargetIsTerminal` is asked before the popup shows).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub token: FocusToken,
    pub app_id: String,
    pub wm_class: String,
    pub is_terminal: bool,
}

/// One `ShortcutActivated`, with the pointer position at the press (§2.4: global logical coords).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutEvent {
    pub target: Target,
    pub pointer: (i32, i32),
}

/// `popup-position` (§4.4), decided by the app from settings; the extension computes the geometry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PopupPosition {
    Cursor,
    PanelIcon,
    Window,
    Center,
    LastPosition,
}

/// One `PresentPopup` request (§5.9): the mode's parameters, in the units the contract names.
#[derive(Debug, Clone, PartialEq)]
pub struct PresentRequest {
    pub position: PopupPosition,
    /// Global logical coordinates of the panel icon (panel-icon only).
    pub anchor: (i32, i32),
    /// 0 = the monitor under the pointer; n ≥ 1 = the n-th monitor (center, last-position).
    pub screen: u32,
    /// Fractions of the chosen monitor's work area for the window's top-middle (last-position).
    pub rel: (f64, f64),
}

/// What `PresentPopup` answered. `Failed` is everything the app cannot act on (D-Bus error, no
/// reply, bridge not `Ok`); `Degraded` means Mutter placed the window instead (§15 item 21).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresentOutcome {
    Placed,
    NoWindow,
    Degraded,
    Failed,
}

/// What `SlidePopup` answered. `Right` or `Left` indicates the side the preview was opened towards;
/// `NoWindow` means the popup was not found; `Failed` is a D-Bus error or unknown result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlideOutcome {
    Right,
    Left,
    NoWindow,
    Failed,
}

/// One key combo the extension can send (`ReturnFocusAndPaste`'s `key_combo`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Combo {
    ShiftInsert,
    CtrlShiftInsert,
    CtrlV,
    CtrlShiftV,
    None,
}

impl Combo {
    /// The wire name, exactly as the contract spells it.
    pub fn as_wire(self) -> &'static str {
        match self {
            Combo::ShiftInsert => "shift-insert",
            Combo::CtrlShiftInsert => "ctrl-shift-insert",
            Combo::CtrlV => "ctrl-v",
            Combo::CtrlShiftV => "ctrl-shift-v",
            Combo::None => "none",
        }
    }

    /// Parse a `paste-key-overrides` value; `None` for anything outside the five names.
    pub fn from_wire(value: &str) -> Option<Self> {
        match value {
            "shift-insert" => Some(Combo::ShiftInsert),
            "ctrl-shift-insert" => Some(Combo::CtrlShiftInsert),
            "ctrl-v" => Some(Combo::CtrlV),
            "ctrl-shift-v" => Some(Combo::CtrlShiftV),
            "none" => Some(Combo::None),
            _ => None,
        }
    }
}

/// What `ReturnFocusAndPaste` answered. `Focused` is `key_combo = "none"`; `Timeout` means the
/// target never reported focus-in within 500 ms (§11.3). `Failed` is a D-Bus error or no reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasteOutcome {
    Pasted,
    Focused,
    NoTarget,
    Timeout,
    Failed,
}

/// §5.8's `deliver_paste` decision: only `Pasted` is "delivered"; everything else means the item
/// stays on the clipboard and TASK-2.3.3 sends the "press Ctrl+V" notification (§15 item 7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasteDelivery {
    Delivered,
    NotifyFailed,
}

/// App ids / WM classes that need `Ctrl+Shift+Insert`; copied verbatim from §5.8 (spike S3
/// verified the first three on GNOME 50, the rest are `MANUAL-CHECKS` rows).
pub const KNOWN_TERMINALS: [&str; 12] = [
    "org.gnome.Terminal",
    "org.gnome.Ptyxis",
    "XTerm",
    "org.gnome.Console",
    "com.mitchellh.ghostty",
    "kitty",
    "Alacritty",
    "org.wezfurlong.wezterm",
    "com.gexperts.Tilix",
    "foot",
    "terminator",
    "io.elementary.terminal",
];

/// Terminals that paste with `Shift+Insert`: Konsole's `Ctrl+Shift+Insert` pastes the X11 selection (C-117).
const SHIFT_INSERT_TERMINALS: [&str; 2] = ["org.kde.konsole", "org.kde.yakuake"];

/// §5.8's `paste_combo`, pure: an override for the app's id wins; then a terminal but KDE's (by the
/// extension's answer or the list) takes Ctrl+Shift+Insert; everything else Shift+Insert, which is
/// layout-independent (spike S3). The id is `app_id` when non-empty, else `wm_class` — non-GTK and
/// XWayland apps have an empty `app_id` (spike S3).
pub fn choose_combo(target: &Target, overrides: &HashMap<String, String>) -> Combo {
    let id = if target.app_id.is_empty() {
        target.wm_class.as_str()
    } else {
        target.app_id.as_str()
    };
    if let Some(value) = overrides.get(id) {
        match Combo::from_wire(value) {
            Some(combo) => return combo,
            None => tracing::warn!(
                app_id = ?id,
                key = "paste-key-overrides",
                "unknown paste-key-overrides value ignored"
            ),
        }
    }
    if SHIFT_INSERT_TERMINALS.contains(&id) {
        return Combo::ShiftInsert;
    }
    if target.is_terminal || KNOWN_TERMINALS.contains(&id) {
        return Combo::CtrlShiftInsert;
    }
    Combo::ShiftInsert
}

/// §5.8's outcome mapping: `Pasted` is delivered, everything else (including `Focused` for an
/// explicit `none`, and `Failed`) notifies and leaves the item on the clipboard.
pub fn deliver_paste(outcome: PasteOutcome) -> PasteDelivery {
    match outcome {
        PasteOutcome::Pasted => PasteDelivery::Delivered,
        PasteOutcome::Focused
        | PasteOutcome::Timeout
        | PasteOutcome::NoTarget
        | PasteOutcome::Failed => PasteDelivery::NotifyFailed,
    }
}

/// The popup's desktop side. An implementation lives for one verified bridge owner; a new probe
/// result (owner changed, extension reloaded) means a new instance and the old streams end
/// (TASK-2.2.3; TASK-2.3.2 wires that lifecycle).
#[allow(async_fn_in_trait)] // internal to the workspace; no Send bound needed on the GLib main context
pub trait PopupBackend {
    /// `ShortcutActivated`, boundary-checked, with `Target::is_terminal` already resolved.
    fn shortcut_events(&self) -> impl Stream<Item = ShortcutEvent>;
    /// `PopupMoved` as the fractions the contract carries (§5.9 last-position).
    fn moved_events(&self) -> impl Stream<Item = (f64, f64)>;
    /// `PresentPopup`; see the API-CONTRACT for the result mapping. Callers must not await this
    /// before their window is shown: the extension answers only after the window appeared
    /// (or after 1,000 ms without it) — awaiting first would make every opening `"no-window"`.
    async fn present(&self, request: &PresentRequest) -> PresentOutcome;
    /// `ReturnFocusAndPaste`; the caller maps the outcome with [`deliver_paste`].
    async fn paste(&self, target: &Target, combo: Combo) -> PasteOutcome;
    /// `SlidePopup`: asks the desktop backend to slide the popup by `extra_width` pixels.
    async fn slide(&self, extra_width: i32) -> SlideOutcome;
}

/// What a drag on the popup does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grab {
    Move,
    Resize(Edges),
}

/// What a finished drag leaves to save.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Released {
    Moved,
    /// The new size along each dragged axis.
    Resized {
        width: Option<i32>,
        height: Option<i32>,
    },
}

/// A popup the compositor neither places, moves nor resizes (a layer surface, C-104): the app does it.
/// Points are in the window's own coordinates.
pub trait OwnFrame {
    /// Puts the popup where its next frame shows it. `pointer` is the press's; an opening without
    /// one is centred (§15 item 24).
    fn place(&self, request: &PresentRequest, pointer: Option<(i32, i32)>);
    /// The largest the popup may be where it was placed.
    fn max_size(&self) -> Option<(i32, i32)>;
    /// How much wider the open preview pane may get with the list where it is (C-108).
    fn pane_room(&self) -> Option<i32>;
    /// The window has this size now: keeps it inside the work area.
    fn fit(&self);
    fn grab(&self, grab: Grab, at: (f64, f64));
    fn drag(&self, to: (f64, f64));
    fn release(&self) -> Option<Released>;
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn target(app_id: &str, wm_class: &str, is_terminal: bool) -> Target {
        Target {
            token: FocusToken(3),
            app_id: app_id.into(),
            wm_class: wm_class.into(),
            is_terminal,
        }
    }

    #[test]
    fn known_terminals_is_the_12_of_section_5_8_in_order() {
        // Copied from PROJECT-PLAN §5.8; the order is part of the pin.
        let expected = [
            "org.gnome.Terminal",
            "org.gnome.Ptyxis",
            "XTerm",
            "org.gnome.Console",
            "com.mitchellh.ghostty",
            "kitty",
            "Alacritty",
            "org.wezfurlong.wezterm",
            "com.gexperts.Tilix",
            "foot",
            "terminator",
            "io.elementary.terminal",
        ];
        assert_eq!(KNOWN_TERMINALS, expected);
    }

    #[test]
    fn choose_combo_prefers_an_override_over_the_terminal_answer() {
        let overrides = HashMap::from([("org.gnome.Ptyxis".to_string(), "ctrl-v".to_string())]);
        // An override wins over the terminal answer and the list.
        assert_eq!(
            choose_combo(
                &target("org.gnome.Ptyxis", "org.gnome.Ptyxis", true),
                &overrides
            ),
            Combo::CtrlV
        );
        // app_id is empty for non-GTK/XWayland apps: the override is looked up by wm_class.
        let xterm = HashMap::from([("XTerm".to_string(), "none".to_string())]);
        assert_eq!(
            choose_combo(&target("", "XTerm", true), &xterm),
            Combo::None
        );
    }

    #[test]
    fn kde_terminals_get_shift_insert_even_when_known_as_terminals() {
        for id in ["org.kde.konsole", "org.kde.yakuake"] {
            for is_terminal in [false, true] {
                assert_eq!(
                    choose_combo(&target(id, id, is_terminal), &HashMap::new()),
                    Combo::ShiftInsert
                );
            }
        }
        let overrides =
            HashMap::from([("org.kde.konsole".to_string(), "ctrl-shift-v".to_string())]);
        assert_eq!(
            choose_combo(&target("org.kde.konsole", "konsole", true), &overrides),
            Combo::CtrlShiftV
        );
    }

    #[test]
    fn choose_combo_looks_up_the_override_by_wm_class() {
        let overrides = HashMap::from([("XTerm".to_string(), "ctrl-v".to_string())]);
        assert_eq!(
            choose_combo(&target("", "XTerm", false), &overrides),
            Combo::CtrlV
        );
    }

    #[test]
    fn choose_combo_ignores_an_invalid_override_and_falls_through() {
        let overrides = HashMap::from([("kitty".to_string(), "super-v".to_string())]);
        assert_eq!(
            choose_combo(&target("kitty", "kitty", false), &overrides),
            Combo::CtrlShiftInsert // in KNOWN_TERMINALS
        );
        assert_eq!(
            choose_combo(&target("some.app", "some.app", false), &overrides),
            Combo::ShiftInsert
        );
    }

    #[test]
    fn choose_combo_terminal_answer_or_list_gives_ctrl_shift_insert() {
        assert_eq!(
            choose_combo(&target("unknown.app", "unknown.app", true), &HashMap::new()),
            Combo::CtrlShiftInsert
        );
        assert_eq!(
            choose_combo(&target("", "XTerm", false), &HashMap::new()),
            Combo::CtrlShiftInsert
        );
        assert_eq!(
            choose_combo(
                &target("org.gnome.TextEditor", "org.gnome.TextEditor", false),
                &HashMap::new()
            ),
            Combo::ShiftInsert
        );
    }

    #[test]
    fn combo_wire_names_round_trip() {
        for (combo, wire) in [
            (Combo::ShiftInsert, "shift-insert"),
            (Combo::CtrlShiftInsert, "ctrl-shift-insert"),
            (Combo::CtrlV, "ctrl-v"),
            (Combo::CtrlShiftV, "ctrl-shift-v"),
            (Combo::None, "none"),
        ] {
            assert_eq!(combo.as_wire(), wire);
            assert_eq!(Combo::from_wire(wire), Some(combo));
        }
        assert_eq!(Combo::from_wire("Shift-Insert"), None);
        assert_eq!(Combo::from_wire(""), None);
    }

    #[test]
    fn deliver_paste_maps_pasted_to_delivered_and_everything_else_to_notify() {
        assert_eq!(
            deliver_paste(PasteOutcome::Pasted),
            PasteDelivery::Delivered
        );
        for outcome in [
            PasteOutcome::Focused,
            PasteOutcome::Timeout,
            PasteOutcome::NoTarget,
            PasteOutcome::Failed,
        ] {
            assert_eq!(deliver_paste(outcome), PasteDelivery::NotifyFailed);
        }
    }
}
