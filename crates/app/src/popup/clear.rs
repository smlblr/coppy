//! SCR-04 Clear confirmation dialog and clear execution (TASK-2.3.6).

use gettextrs::gettext;
use gtk4::gdk;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClearKind {
    Clear,
    ClearAll,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClearOutcomeDecision {
    Execute { write_suppress_setting: bool },
    Dismiss,
}

/// Pure helper: whether confirmation dialog should be skipped (TASK-2.3.6 Criterion 3).
pub fn should_suppress_alert(suppress_clear_alert: bool) -> bool {
    suppress_clear_alert
}

/// Pure helper: determine Clear vs ClearAll action kind based on Shift modifier (TASK-2.3.6 Criterion 3).
pub fn determine_clear_kind(shift_held: bool) -> ClearKind {
    if shift_held {
        ClearKind::ClearAll
    } else {
        ClearKind::Clear
    }
}

/// Pure decision logic on dialog response (TASK-2.3.6 Criterion 3).
///
/// "Don't ask again" sets `suppress-clear-alert = true` ONLY when the response is "clear".
/// A ticked box with "cancel" (or Escape / window dismissal) must NOT silence future alerts.
pub fn handle_dialog_response(response: &str, dont_ask_again: bool) -> ClearOutcomeDecision {
    if response == "clear" {
        ClearOutcomeDecision::Execute {
            write_suppress_setting: dont_ask_again,
        }
    } else {
        ClearOutcomeDecision::Dismiss
    }
}

/// Builds the stock `AdwAlertDialog` for SCR-04 (TASK-2.3.6).
///
/// Heading: "Are you sure you want to clear the history?"
/// Body: "You can't undo this action."
/// Check: "Don't ask again"
/// Responses: "cancel" (default, close) and "clear" (destructive)
/// No Linuxxy CSS reaches this dialog (Hierarchy of Truth Level 1).
pub fn build_clear_alert() -> (adw::AlertDialog, gtk4::CheckButton) {
    let check = gtk4::CheckButton::builder()
        .label(gettext("Don't ask again"))
        .build();

    let alert = adw::AlertDialog::builder()
        .heading(gettext("Are you sure you want to clear the history?"))
        .body(gettext("You can't undo this action."))
        .extra_child(&check)
        .build();

    alert.add_response("cancel", &gettext("Cancel"));
    alert.add_response("clear", &gettext("Clear"));
    alert.set_response_appearance("clear", adw::ResponseAppearance::Destructive);
    alert.set_default_response(Some("cancel"));
    alert.set_close_response("cancel");

    (alert, check)
}

/// Empties the system clipboard while popup still has focus (TASK-2.3.6; PROJECT-PLAN §5.4).
pub fn clear_system_clipboard_if_needed(enabled: bool, window: &impl IsA<gtk4::Widget>) {
    if enabled {
        let clipboard = window.clipboard();
        let _ = clipboard.set_content(None::<&gdk::ContentProvider>);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_clear_kind_selection() {
        assert_eq!(determine_clear_kind(false), ClearKind::Clear);
        assert_eq!(determine_clear_kind(true), ClearKind::ClearAll);
    }

    #[test]
    fn test_dialog_response_decision() {
        // Clear with checkbox active -> execute with write suppress
        assert_eq!(
            handle_dialog_response("clear", true),
            ClearOutcomeDecision::Execute {
                write_suppress_setting: true,
            }
        );
        // Clear with checkbox unchecked -> execute without write suppress
        assert_eq!(
            handle_dialog_response("clear", false),
            ClearOutcomeDecision::Execute {
                write_suppress_setting: false,
            }
        );
        // Cancel with checkbox active -> Dismiss, do NOT write suppress!
        assert_eq!(
            handle_dialog_response("cancel", true),
            ClearOutcomeDecision::Dismiss
        );
        // Close / Escape -> Dismiss
        assert_eq!(
            handle_dialog_response("close", true),
            ClearOutcomeDecision::Dismiss
        );
    }

    #[test]
    fn test_should_suppress() {
        assert!(!should_suppress_alert(false));
        assert!(should_suppress_alert(true));
    }
}
