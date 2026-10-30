//! The application picker SCR-09 and SCR-10 share: the installed applications by name, or an
//! application id typed as it is (PROJECT-PLAN §15 item 16, C-025).

use std::rc::Rc;

use gettextrs::gettext;
use gtk4::gio;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;

/// An installed application: the id capture compares (the desktop id without `.desktop`), its
/// name, and its icon.
#[derive(Clone)]
pub struct AppEntry {
    pub id: String,
    pub name: String,
    pub icon: Option<gio::Icon>,
}

/// The id as the stored lists hold it: trimmed, without the `.desktop` suffix.
pub fn desktop_id(raw: &str) -> String {
    let raw = raw.trim();
    raw.strip_suffix(".desktop").unwrap_or(raw).to_string()
}

impl AppEntry {
    pub fn from_info(info: &gio::AppInfo) -> Option<Self> {
        let id = desktop_id(info.id()?.as_str());
        (!id.is_empty()).then(|| Self {
            id,
            name: info.display_name().to_string(),
            icon: info.icon(),
        })
    }
}

/// Every application the desktop would list, by name.
pub fn installed_apps() -> Vec<AppEntry> {
    let mut apps: Vec<AppEntry> = gio::AppInfo::all()
        .iter()
        .filter(|info| info.should_show())
        .filter_map(AppEntry::from_info)
        .collect();
    apps.sort_by_key(|app| app.name.to_lowercase());
    apps.dedup_by(|a, b| a.id == b.id);
    apps
}

/// An `ActionRow` for a stored application id: its icon and name with the raw id beneath — the
/// string that is matched — or, for an id with no installed entry, the generic icon and the id.
pub fn app_row(apps: &[AppEntry], id: &str) -> adw::ActionRow {
    let row = adw::ActionRow::new();
    describe_app(&row, apps, id);
    row
}

/// Fills any action row (a combo row included) with the application's icon, name and id.
pub fn describe_app(
    row: &(impl IsA<adw::ActionRow> + IsA<adw::PreferencesRow>),
    apps: &[AppEntry],
    id: &str,
) {
    row.set_use_markup(false);
    let image = match apps.iter().find(|app| app.id == id) {
        Some(app) => {
            row.set_title(&app.name);
            row.set_subtitle(id);
            app.icon
                .as_ref()
                .map_or_else(generic_icon, gtk4::Image::from_gicon)
        }
        None => {
            row.set_title(id);
            generic_icon()
        }
    };
    image.set_accessible_role(gtk4::AccessibleRole::Presentation);
    row.add_prefix(&image);
}

fn generic_icon() -> gtk4::Image {
    gtk4::Image::from_icon_name("application-x-executable-symbolic")
}

/// Shows the picker over `parent`; `on_pick` gets the chosen or typed id, and the dialog closes.
pub fn present(
    parent: &impl IsA<gtk4::Widget>,
    apps: Vec<AppEntry>,
    on_pick: Rc<dyn Fn(String)>,
) -> adw::Dialog {
    let dialog = adw::Dialog::builder()
        .title(gettext("Add Application"))
        .content_width(420)
        .content_height(560)
        .build();
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    let body = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    body.set_margin_start(12);
    body.set_margin_end(12);
    body.set_margin_bottom(12);
    let search = gtk4::SearchEntry::new();
    search.set_placeholder_text(Some(&gettext("Search applications")));
    body.append(&search);

    let list = gtk4::ListBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build();
    for app in &apps {
        let row = app_row(&apps, &app.id);
        row.set_activatable(true);
        let (on_pick, dialog, id) = (on_pick.clone(), dialog.clone(), app.id.clone());
        row.connect_activated(move |_| {
            on_pick(id.clone());
            dialog.close();
        });
        list.append(&row);
    }
    {
        let search = search.clone();
        list.set_filter_func(move |row| {
            let query = search.text().to_lowercase();
            query.is_empty()
                || row.downcast_ref::<adw::ActionRow>().is_some_and(|row| {
                    row.title().to_lowercase().contains(&query)
                        || row
                            .subtitle()
                            .is_some_and(|id| id.to_lowercase().contains(&query))
                })
        });
    }
    {
        let list = list.clone();
        search.connect_search_changed(move |_| list.invalidate_filter());
    }
    let scrolled = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vexpand(true)
        .child(&list)
        .build();
    body.append(&scrolled);

    let typed = adw::EntryRow::builder()
        .title(gettext("Or type an application id"))
        .show_apply_button(true)
        .build();
    {
        let (on_pick, dialog) = (on_pick, dialog.clone());
        typed.connect_apply(move |row| {
            let id = desktop_id(&row.text());
            if !id.is_empty() {
                on_pick(id);
                dialog.close();
            }
        });
    }
    let typed_group = adw::PreferencesGroup::new();
    typed_group.add(&typed);
    body.append(&typed_group);
    toolbar.set_content(Some(&body));
    dialog.set_child(Some(&toolbar));
    dialog.present(Some(parent));
    dialog
}

#[cfg(test)]
mod tests {
    use super::desktop_id;

    #[test]
    fn a_desktop_id_loses_its_suffix_and_surrounding_space_only() {
        assert_eq!(
            desktop_id("org.gnome.TextEditor.desktop"),
            "org.gnome.TextEditor"
        );
        assert_eq!(desktop_id("  firefox_firefox.desktop "), "firefox_firefox");
        assert_eq!(desktop_id("com.microsoft.VSCode"), "com.microsoft.VSCode");
        assert_eq!(desktop_id("my.desktop.app"), "my.desktop.app");
        assert_eq!(desktop_id(" xterm "), "xterm");
    }
}
