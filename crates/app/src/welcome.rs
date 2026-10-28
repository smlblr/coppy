//! SCR-05 Welcome (TASK-3.2.2): a stock `AdwWindow`, shown once on the first GNOME launch.
//! It informs and asks nothing; capture is already running (topics/first-run-consent.md).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk4::gio;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::banner::{self, BannerButton, BannerInputs, BridgeView};
use crate::shortcut_row::ShortcutRow;
use crate::shortcuts;

#[allow(dead_code)] // the display suite reads the window and its rows
pub fn should_present(is_gnome: bool, welcome_shown: bool) -> bool {
    is_gnome && !welcome_shown
}

#[derive(Clone)]
pub struct WelcomeActions {
    pub enable: Rc<dyn Fn()>,
    pub logout: Rc<dyn Fn()>,
}

impl WelcomeActions {
    pub fn from_connection(connection: &zbus::Connection) -> Self {
        let enable_connection = connection.clone();
        let logout_connection = connection.clone();
        Self {
            enable: Rc::new(move || {
                let connection = enable_connection.clone();
                gtk4::glib::MainContext::ref_thread_default().spawn_local(async move {
                    if let Err(error) = linuxxy_desktop::gnome::enable_extension(&connection).await
                    {
                        tracing::warn!(?error, "enabling the GNOME extension failed");
                    }
                });
            }),
            logout: Rc::new(move || {
                let connection = logout_connection.clone();
                gtk4::glib::MainContext::ref_thread_default().spawn_local(async move {
                    if let Err(error) = linuxxy_desktop::gnome::log_out(&connection).await {
                        tracing::warn!(?error, "requesting logout failed");
                    }
                });
            }),
        }
    }
}

struct Status {
    row: adw::ActionRow,
    icon: gtk4::Image,
    buttons: Vec<gtk4::Button>,
    settle_generation: Cell<u64>,
    current: BridgeView,
    actions: WelcomeActions,
}

#[allow(dead_code)] // the display suite reads the window and its rows
#[derive(Clone)]
pub struct Welcome {
    window: adw::Window,
    status: Rc<RefCell<Status>>,
    settings: gio::Settings,
    shortcut: ShortcutRow,
}

#[allow(dead_code)]
impl Welcome {
    pub fn new(
        app: &adw::Application,
        settings: gio::Settings,
        actions: WelcomeActions,
        scan: shortcuts::Scan,
    ) -> Self {
        let window = adw::Window::builder()
            .application(app)
            .title("Welcome to Linuxxy")
            .default_width(480)
            .default_height(600)
            .build();
        let toolbar = adw::ToolbarView::new();
        let header = adw::HeaderBar::new();
        header.set_show_title(false);
        toolbar.add_top_bar(&header);

        let scroll = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vexpand(true)
            .build();
        let clamp = adw::Clamp::builder().maximum_size(400).build();
        let body = gtk4::Box::new(gtk4::Orientation::Vertical, 24);
        body.set_margin_top(12);
        body.set_margin_bottom(24);
        body.set_margin_start(12);
        body.set_margin_end(12);
        clamp.set_child(Some(&body));
        scroll.set_child(Some(&clamp));
        toolbar.set_content(Some(&scroll));
        window.set_content(Some(&toolbar));

        let icon = app_icon();
        icon.set_accessible_role(gtk4::AccessibleRole::Presentation);
        icon.add_css_class("icon-dropshadow");
        icon.set_halign(gtk4::Align::Center);
        body.append(&icon);

        let title = gtk4::Label::new(Some("Welcome to Linuxxy"));
        title.add_css_class("title-1");
        title.set_justify(gtk4::Justification::Center);
        title.set_halign(gtk4::Align::Center);
        body.append(&title);

        let description = gtk4::Label::new(Some(
            "Linuxxy keeps everything you copy in a history on this computer. Copies that password managers mark as secret are skipped.",
        ));
        description.set_wrap(true);
        description.set_justify(gtk4::Justification::Center);
        description.set_halign(gtk4::Align::Center);
        body.append(&description);

        let capture_group = adw::PreferencesGroup::builder()
            .title("Clipboard capture")
            .build();
        let status_row = adw::ActionRow::builder().title("Capture is on").build();
        let status_icon = gtk4::Image::from_icon_name("object-select-symbolic");
        status_icon.set_accessible_role(gtk4::AccessibleRole::Presentation);
        let status = Rc::new(RefCell::new(Status {
            row: status_row.clone(),
            icon: status_icon.clone(),
            buttons: Vec::new(),
            settle_generation: Cell::new(0),
            current: BridgeView::Ok,
            actions: actions.clone(),
        }));
        status_row.add_prefix(&status_icon);
        capture_group.add(&status_row);
        body.append(&capture_group);
        status.borrow_mut().apply(&BridgeView::Ok);

        let shortcut_group = adw::PreferencesGroup::builder().title("Shortcut").build();
        let shortcut = ShortcutRow::new(scan.popup_shortcut.as_deref().unwrap_or("<Alt>v"));
        if let Some(first) = scan.holders.first() {
            shortcut.set_subtitle(Some(&format!("Used by “{}”", first.name)));
            let offer = gtk4::Button::with_label("Use Alt+Shift+V");
            offer.set_valign(gtk4::Align::Center);
            let shortcut_for_offer = shortcut.clone();
            offer.connect_clicked(move |_| {
                if shortcuts::use_offered_system(shortcuts::OFFERED_SHORTCUT) {
                    shortcut_for_offer.set_accelerator(shortcuts::OFFERED_SHORTCUT);
                } else {
                    tracing::warn!("the offered popup shortcut was refused");
                }
            });
            shortcut.widget().add_suffix(&offer);
            // One button per holder (plan §4): a row that named only the first left the other
            // holders invisible, and its take could not reach an extension's own schema.
            for holder in &scan.holders {
                let take = gtk4::Button::with_label(&format!("Take it from “{}”", holder.name));
                take.set_valign(gtk4::Align::Center);
                let holder_for_take = holder.clone();
                take.connect_clicked(move |_| {
                    if !shortcuts::take_from_system(&holder_for_take) {
                        tracing::warn!("taking the popup shortcut was refused");
                    }
                });
                shortcut.widget().add_suffix(&take);
            }
        } else if scan.popup_shortcut.is_none() {
            shortcut.set_subtitle(Some("The GNOME extension is needed for this shortcut"));
        }
        shortcut_group.add(shortcut.widget());
        body.append(&shortcut_group);

        let close_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        close_box.set_halign(gtk4::Align::Center);
        close_box.set_margin_top(6);
        close_box.set_margin_bottom(12);
        let close = gtk4::Button::with_label("Close");
        close.add_css_class("pill");
        close.add_css_class("suggested-action");
        close.set_size_request(170, 34);
        let window_for_close = window.clone();
        close.connect_clicked(move |_| window_for_close.close());
        close_box.append(&close);
        toolbar.add_bottom_bar(&close_box);

        Self {
            window,
            status,
            settings,
            shortcut,
        }
    }

    pub fn window(&self) -> &adw::Window {
        &self.window
    }

    pub fn status_row(&self) -> adw::ActionRow {
        self.status.borrow().row.clone()
    }

    pub fn shortcut_row(&self) -> &ShortcutRow {
        &self.shortcut
    }

    pub fn present(&self) {
        // C-040: set at presentation, not on Close — a crash or logout before Close must not
        // bring the window back.
        self.settings.set_boolean("welcome-shown", true).ok();
        self.window.present();
    }

    /// Non-`Ok` bridge views must hold for two seconds: GNOME disables and re-enables every
    /// extension on a screen lock, so an instantaneous Disabled is not the user's state.
    pub fn set_bridge_view(&self, view: BridgeView) {
        if view == BridgeView::Ok {
            self.status
                .borrow()
                .settle_generation
                .set(self.status.borrow().settle_generation.get() + 1);
            self.status.borrow_mut().apply(&view);
            self.status.borrow_mut().current = view;
            return;
        }
        if matches!(view, BridgeView::Transient | BridgeView::NotGnome) {
            return;
        }
        let generation = self.status.borrow().settle_generation.get() + 1;
        self.status.borrow().settle_generation.set(generation);
        let weak = Rc::downgrade(&self.status);
        gtk4::glib::timeout_add_local(Duration::from_secs(2), move || {
            let Some(status) = weak.upgrade() else {
                return gtk4::glib::ControlFlow::Break;
            };
            if status.borrow().settle_generation.get() != generation {
                return gtk4::glib::ControlFlow::Break;
            }
            status.borrow_mut().apply(&view);
            status.borrow_mut().current = view.clone();
            gtk4::glib::ControlFlow::Break
        });
    }

    pub fn current_bridge_view(&self) -> BridgeView {
        self.status.borrow().current.clone()
    }
}

fn app_icon() -> gtk4::Image {
    let development = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("data/icons/hicolor/scalable/apps/io.github.smlblr.Linuxxy.svg");
    let image = if development.is_file() {
        gtk4::Image::from_file(&development)
    } else {
        gtk4::Image::from_icon_name("io.github.smlblr.Linuxxy")
    };
    image.set_pixel_size(96);
    image
}

impl Status {
    fn apply(&mut self, view: &BridgeView) {
        for button in self.buttons.drain(..) {
            self.row.remove(&button);
        }
        self.row.set_subtitle("");
        self.row.set_subtitle_lines(0);
        match view {
            BridgeView::Ok | BridgeView::Transient | BridgeView::NotGnome => {
                self.icon.set_icon_name(Some("object-select-symbolic"));
                self.row.set_title("Capture is on");
            }
            _ => {
                let inputs = BannerInputs {
                    bridge: view.clone(),
                    capture_pause: None,
                    set_aside: None,
                    ignore_events: false,
                };
                let Some(banner) = banner::banner_for(&inputs) else {
                    self.icon.set_icon_name(Some("object-select-symbolic"));
                    self.row.set_title("Capture is on");
                    return;
                };
                self.icon.set_icon_name(Some("dialog-warning-symbolic"));
                match &banner.condition {
                    banner::Condition::Disabled => {
                        self.row.set_title("Enable the GNOME extension");
                        self.row.set_subtitle(
                            "Clipboard capture is off — the Linuxxy GNOME extension is turned off",
                        );
                    }
                    banner::Condition::NeedsLogout => {
                        self.row
                            .set_title("Log out and back in once to finish setup");
                    }
                    _ => self.row.set_title(&banner::copy(&banner.condition)),
                }
                match banner.button {
                    Some(BannerButton::Enable) => {
                        let button = gtk4::Button::with_label("Enable");
                        button.set_valign(gtk4::Align::Center);
                        let actions = self.actions.clone();
                        button.connect_clicked(move |_| (actions.enable)());
                        self.row.add_suffix(&button);
                        self.buttons.push(button);
                    }
                    Some(BannerButton::LogOut) => {
                        let logout = gtk4::Button::with_label("Log out now");
                        logout.set_valign(gtk4::Align::Center);
                        let actions = self.actions.clone();
                        logout.connect_clicked(move |_| (actions.logout)());
                        self.row.add_suffix(&logout);
                        self.buttons.push(logout.clone());

                        if matches!(banner.condition, banner::Condition::NeedsLogout) {
                            let later = gtk4::Button::with_label("Later");
                            later.set_valign(gtk4::Align::Center);
                            let logout_for_later = logout.clone();
                            let later_for_later = later.clone();
                            later.connect_clicked(move |_| {
                                logout_for_later.set_visible(false);
                                later_for_later.set_visible(false);
                            });
                            self.row.add_suffix(&later);
                            self.buttons.push(later);
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::should_present;

    #[test]
    fn welcome_is_only_for_the_first_gnome_launch() {
        assert!(should_present(true, false));
        assert!(!should_present(true, true));
        assert!(!should_present(false, false));
    }
}
