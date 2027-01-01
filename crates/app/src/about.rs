//! SCR-11 About (TASK-3.3.6): a stock `AdwAboutDialog` with Maccy's credit and the licence
//! notices of what Coppy carries (PROJECT-PLAN §16.2, §16.6).

use std::cell::RefCell;
use std::rc::Rc;

use gettextrs::gettext;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;

const REPOSITORY: &str = "https://github.com/smlblr/coppy";

/// (section title, copyright line, licence text): each file of `LICENSES/`, embedded so a missing
/// file fails the build and nothing is read from a relative path at run time.
pub const LEGAL: [(&str, &str, &str); 5] = [
    (
        "Coppy",
        "Copyright (c) 2026 smlblr",
        include_str!("../../../LICENSES/Coppy.txt"),
    ),
    (
        "Maccy",
        "Copyright (c) 2025 Alex Rodionov",
        include_str!("../../../LICENSES/Maccy.txt"),
    ),
    (
        "fuse-swift",
        "Copyright (c) 2017 Kirollos Risk",
        include_str!("../../../LICENSES/fuse-swift.txt"),
    ),
    (
        "SwiftHEXColors",
        "Copyright (c) 2014 SwiftHEXColors contributors",
        include_str!("../../../LICENSES/SwiftHEXColors.txt"),
    ),
    (
        "adwaita-icon-theme",
        "GNOME Project, https://www.gnome.org",
        include_str!("../../../LICENSES/adwaita-icon-theme.txt"),
    ),
];

thread_local! {
    static OPEN: RefCell<Option<adw::AboutDialog>> = const { RefCell::new(None) };
}

/// Registers `app.show-about`. The popup closes first (SCR-NavigationMap), and a second request
/// presents the dialog that is already open.
pub fn install(app: &adw::Application, hide_popup: Rc<dyn Fn()>) {
    let action = gio::SimpleAction::new("show-about", None);
    action.connect_activate(move |_, _| {
        hide_popup();
        show();
    });
    app.add_action(&action);
}

pub fn show() -> adw::AboutDialog {
    if let Some(open) = open_dialog() {
        open.present(None::<&gtk4::Widget>);
        return open;
    }
    crate::preferences::ensure_dev_icons();
    let dialog = adw::AboutDialog::builder()
        .application_name("Coppy")
        .application_icon("io.github.smlblr.Coppy")
        .version(env!("CARGO_PKG_VERSION"))
        .developer_name("smlblr")
        .developers(vec!["smlblr".to_string()])
        .comments(gettext("A clipboard manager for Linux, based on Maccy."))
        .website(REPOSITORY)
        .issue_url(format!("{REPOSITORY}/issues"))
        .license_type(gtk4::License::MitX11)
        .build();
    dialog.add_acknowledgement_section(
        Some(&gettext("Built on")),
        &[
            "Maccy (MIT, © 2025 Alex Rodionov) https://github.com/p0deje/Maccy",
            "fuse-swift 1.4.0 https://github.com/krisk/fuse-swift",
            "SwiftHEXColors 1.4.1 https://github.com/thii/SwiftHEXColors",
        ],
    );
    dialog.add_acknowledgement_section(
        Some(&gettext("Translations")),
        &[&gettext(
            "Translations from Maccy's translators; other strings machine-translated",
        )],
    );
    // The text is markup to the dialog: an address in angle brackets (fuse-swift's notice) would
    // otherwise end the paragraph and show nothing.
    for (title, copyright, text) in LEGAL {
        dialog.add_legal_section(
            title,
            Some(&glib::markup_escape_text(copyright)),
            gtk4::License::Custom,
            Some(&glib::markup_escape_text(text)),
        );
    }
    dialog.connect_closed(|_| OPEN.with(|open| *open.borrow_mut() = None));
    OPEN.with(|open| *open.borrow_mut() = Some(dialog.clone()));
    dialog.present(None::<&gtk4::Widget>);
    dialog
}

/// The open dialog, if any.
pub fn open_dialog() -> Option<adw::AboutDialog> {
    OPEN.with(|open| open.borrow().clone())
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::LEGAL;

    #[test]
    fn each_licence_file_has_a_section_and_coppys_is_the_repositorys_licence() {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../LICENSES");
        for (title, _, text) in LEGAL {
            assert!(!text.trim().is_empty(), "{title} is not empty");
        }
        let own = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../LICENSE"))
            .expect("the repository's LICENSE");
        assert_eq!(
            LEGAL[0].2, own,
            "LICENSES/Coppy.txt is the repository's LICENSE"
        );
        let mut files: Vec<String> = std::fs::read_dir(root)
            .expect("LICENSES/")
            .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
            .collect();
        files.sort();
        let mut titles: Vec<String> = LEGAL
            .iter()
            .map(|(title, ..)| format!("{title}.txt"))
            .collect();
        titles.sort();
        assert_eq!(files, titles, "one legal section per file in LICENSES/");
    }
}
