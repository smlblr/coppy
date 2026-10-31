//! Binds the pure banner model to the stock `AdwBanner` (TASK-3.2.3). No Coppy stylesheet rule
//! targets the banner.

use std::cell::RefCell;
use std::rc::Rc;

use gettextrs::gettext;
use gtk4::prelude::*;
use libadwaita as adw;

use crate::banner::{self, Banner, BannerButton, Condition};

#[derive(Clone)]
pub struct BannerActions {
    pub enable: Rc<dyn Fn()>,
    pub logout: Rc<dyn Fn()>,
    pub delete: Rc<dyn Fn()>,
}

/// AdwBanner caps its title label at three lines and cuts the rest with an ellipsis; SCR-01 wants
/// the text wrapped as far as it needs (TASK-3.4.3: the German "not installed" copy at 200 px).
fn show_whole_title(banner: &adw::Banner, title: &str) {
    let mut stack = vec![banner.clone().upcast::<gtk4::Widget>()];
    while let Some(widget) = stack.pop() {
        if let Some(label) = widget.downcast_ref::<gtk4::Label>() {
            if label.text() == title {
                label.set_lines(-1);
                label.set_ellipsize(gtk4::pango::EllipsizeMode::None);
            }
        }
        let mut child = widget.first_child();
        while let Some(next) = child {
            child = next.next_sibling();
            stack.push(next);
        }
    }
}

#[derive(Clone)]
pub struct BannerView {
    banner: adw::Banner,
    current: Rc<RefCell<Option<Banner>>>,
}

impl BannerView {
    pub fn new(banner: adw::Banner, actions: BannerActions) -> Self {
        let current: Rc<RefCell<Option<Banner>>> = Rc::new(RefCell::new(None));
        let clicked = current.clone();
        banner.connect_button_clicked(move |_| {
            match clicked.borrow().as_ref().and_then(|banner| banner.button) {
                Some(BannerButton::Enable) => (actions.enable)(),
                Some(BannerButton::LogOut) => (actions.logout)(),
                Some(BannerButton::DeleteSetAside) => (actions.delete)(),
                None => {}
            }
        });
        Self { banner, current }
    }

    pub fn set(&self, next: Option<Banner>) {
        let Some(next_banner) = next else {
            self.banner.set_revealed(false);
            *self.current.borrow_mut() = None;
            return;
        };
        let title = banner::copy(&next_banner.condition);
        // The title holds a path and translations, never markup; libadwaita ≤ 1.7 parses it by
        // default (TASK-3.2.3-R2).
        self.banner.set_use_markup(false);
        self.banner.set_title(&title);
        show_whole_title(&self.banner, &title);
        let label = match next_banner.button {
            Some(BannerButton::Enable) => Some(gettext("Enable")),
            Some(BannerButton::LogOut) => Some(gettext("Log out now")),
            Some(BannerButton::DeleteSetAside) => Some(gettext("Delete")),
            None => None,
        };
        self.banner.set_button_label(label.as_deref());
        self.banner.set_revealed(true);
        *self.current.borrow_mut() = Some(next_banner);
    }

    #[allow(dead_code)] // display tests read the bound banner
    pub fn current(&self) -> Option<Banner> {
        self.current.borrow().clone()
    }
}

/// The condition copy used by both the banner and SCR-05's status row.
#[allow(dead_code)]
pub fn condition_copy(condition: &Condition) -> String {
    banner::copy(condition)
}
