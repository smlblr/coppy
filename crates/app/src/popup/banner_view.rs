//! Binds the pure banner model to the stock `AdwBanner` (TASK-3.2.3). No Linuxxy stylesheet rule
//! targets the banner.

use std::cell::RefCell;
use std::rc::Rc;

use gettextrs::gettext;
use libadwaita as adw;

use crate::banner::{self, Banner, BannerButton, Condition};

#[derive(Clone)]
pub struct BannerActions {
    pub enable: Rc<dyn Fn()>,
    pub logout: Rc<dyn Fn()>,
    pub delete: Rc<dyn Fn()>,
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
        self.banner.set_title(&banner::copy(&next_banner.condition));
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
