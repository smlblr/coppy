//! SCR-05 Welcome (TASK-3.2.2): a stock `AdwWindow`, shown once on the first GNOME launch.
//! It informs and asks nothing; capture is already running (topics/first-run-consent.md).

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::pin::Pin;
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

/// What the shortcut offer writes, and the scan that redraws it afterwards; injected so a test
/// can press *Use* or *Take* without touching the desktop (TASK-3.2.2-R2).
#[derive(Clone)]
pub struct ShortcutActions {
    pub use_offered: Rc<dyn Fn(&str) -> bool>,
    pub take: Rc<dyn Fn(&shortcuts::Holder) -> bool>,
    pub rescan: Rc<dyn Fn() -> Pin<Box<dyn Future<Output = shortcuts::Scan>>>>,
}

impl ShortcutActions {
    pub fn system() -> Self {
        Self {
            use_offered: Rc::new(shortcuts::use_offered_system),
            take: Rc::new(shortcuts::take_from_system),
            rescan: Rc::new(|| Box::pin(shortcuts::system_async())),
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
    offer: gtk4::FlowBox,
    shortcut_actions: ShortcutActions,
    rescan_generation: Rc<Cell<u64>>,
}

#[allow(dead_code)]
impl Welcome {
    pub fn new(
        app: &adw::Application,
        settings: gio::Settings,
        actions: WelcomeActions,
        shortcut_actions: ShortcutActions,
        scan: Option<shortcuts::Scan>,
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
        let shortcut = ShortcutRow::new("<Alt>v");
        // C-047: the offer sits on its own line under the row; as row suffixes it squeezed the
        // title to one character per line.
        let offer = gtk4::FlowBox::builder()
            .selection_mode(gtk4::SelectionMode::None)
            .column_spacing(6)
            .row_spacing(6)
            .margin_top(6)
            .visible(false)
            .build();
        shortcut_group.add(shortcut.widget());
        shortcut_group.add(&offer);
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

        let welcome = Self {
            window,
            status,
            settings,
            shortcut,
            offer,
            shortcut_actions,
            rescan_generation: Rc::new(Cell::new(0)),
        };
        if let Some(scan) = scan {
            welcome.set_scan(scan);
        }
        welcome
    }

    pub fn offer(&self) -> &gtk4::FlowBox {
        &self.offer
    }

    /// Draws the shortcut row from a scan: the accelerator, who holds it, and one button to
    /// move away plus one *Take* per holder (plan §4); no holder, no offer.
    pub fn set_scan(&self, scan: shortcuts::Scan) {
        if let Some(accelerator) = scan.popup_shortcut.as_deref() {
            self.shortcut.set_accelerator(accelerator);
        }
        while let Some(child) = self.offer.first_child() {
            self.offer.remove(&child);
        }
        if scan.holders.is_empty() {
            self.shortcut.set_subtitle(
                scan.popup_shortcut
                    .is_none()
                    .then_some("The GNOME extension is needed for this shortcut"),
            );
            self.offer.set_visible(false);
            return;
        }
        let names: Vec<String> = scan
            .holders
            .iter()
            .map(|holder| format!("“{}”", holder.name))
            .collect();
        self.shortcut
            .set_subtitle(Some(&format!("Used by {}", names.join(", "))));
        let use_offered = offer_button("Use Alt+Shift+V");
        let this = self.clone();
        use_offered.connect_clicked(move |_| {
            if (this.shortcut_actions.use_offered)(shortcuts::OFFERED_SHORTCUT) {
                this.shortcut.set_accelerator(shortcuts::OFFERED_SHORTCUT);
                this.rescan();
            } else {
                tracing::warn!("the offered popup shortcut was refused");
            }
        });
        self.offer.append(&use_offered);
        for holder in scan.holders {
            let take = offer_button(&format!("Take it from “{}”", holder.name));
            let this = self.clone();
            take.connect_clicked(move |_| {
                if (this.shortcut_actions.take)(&holder) {
                    this.rescan();
                } else {
                    tracing::warn!("taking the popup shortcut was refused");
                }
            });
            self.offer.append(&take);
        }
        self.offer.set_visible(true);
    }

    /// Two quick presses start two scans that may finish in either order; only the newest draws.
    fn rescan(&self) {
        let generation = self.rescan_generation.get() + 1;
        self.rescan_generation.set(generation);
        let this = self.clone();
        gtk4::glib::MainContext::ref_thread_default().spawn_local(async move {
            let scan = (this.shortcut_actions.rescan)().await;
            if this.rescan_generation.get() == generation {
                this.set_scan(scan);
            }
        });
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

/// A holder's name can outgrow the 400 px column at text scale 1.5; the label wraps rather than
/// being cut (TASK-3.2.2-R2, measured in `check-envelope.sh text-1.5`).
fn offer_button(text: &str) -> gtk4::Button {
    let label = gtk4::Label::builder()
        .label(text)
        .use_markup(false)
        .wrap(true)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .justify(gtk4::Justification::Center)
        .build();
    gtk4::Button::builder().child(&label).build()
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
