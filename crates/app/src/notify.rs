//! The "Copied" desktop notification (TASK-3.2.1, SCR-OVERVIEW → Desktop notifications).
//! GNOME drops a notification whose `.desktop` entry is unresolvable, so the development entry
//! must carry an absolute `Exec` (RUNBOOK §7, MEMORY ui-popup.md).

use gtk4::gio::prelude::ApplicationExt;
use libadwaita as adw;
use unicode_segmentation::UnicodeSegmentation;

/// SCR-OVERVIEW's Copied row: the item's title on one line, at most 100 characters.
pub const MAX_COPIED_GRAPHEMES: usize = 100;

pub fn copied_title(title: &str) -> String {
    let one_line = title.replace(['\n', '\r', '\t'], " ");
    one_line
        .graphemes(true)
        .take(MAX_COPIED_GRAPHEMES)
        .collect()
}

pub fn should_notify(notifications: bool, merged: bool, from_linuxxy: bool) -> bool {
    notifications && !merged && !from_linuxxy
}

pub fn send_copied(app: &adw::Application, title: &str) {
    let title = copied_title(title);
    #[cfg(test)]
    COPIED_SENT.with(|sent| sent.borrow_mut().push(title.clone()));
    let notification = gtk4::gio::Notification::new(&title);
    // One id so a newer copy replaces the older (TASK-3.2.1).
    app.send_notification(Some("copied"), &notification);
}

/// Takes the `copied` notification out of the desktop's list: after Clear, Clear all, the quit
/// clear, or the notified item's own Delete the title it names is no longer in the history
/// (TASK-3.2.1-R1, C-004).
pub fn withdraw(app: &adw::Application) {
    #[cfg(test)]
    WITHDRAWN.with(|count| count.set(count.get() + 1));
    app.withdraw_notification("copied");
}

#[cfg(test)]
thread_local! {
    pub(crate) static COPIED_SENT: std::cell::RefCell<Vec<String>> =
        const { std::cell::RefCell::new(Vec::new()) };
    pub(crate) static WITHDRAWN: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copied_notifications_need_a_new_external_item_and_the_key() {
        assert!(should_notify(true, false, false));
        assert!(!should_notify(false, false, false));
        assert!(!should_notify(true, true, false));
        assert!(!should_notify(true, false, true));
    }

    #[test]
    fn a_copied_title_is_one_line_and_cut_to_100_graphemes() {
        assert_eq!(copied_title("a\nb\tc\r\nd"), "a b c  d");
        assert_eq!(copied_title(&"é".repeat(120)).graphemes(true).count(), 100);
        assert_eq!(copied_title("short"), "short");
    }
}
