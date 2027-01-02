//! The shortcut recorder row shared by Welcome and Preferences (TASK-3.2.2, reused by
//! TASK-3.3.1). It is a stock `AdwActionRow`; nothing here is app-styled.

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;

use gettextrs::gettext;
use gtk4::gdk;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::shortcuts;

type Recorded = Rc<dyn Fn(&ShortcutRow, String)>;
type RecordedSlot = Rc<RefCell<Option<Recorded>>>;

/// A key that only holds a modifier down: pressing it is a step towards a shortcut, not one.
fn is_modifier_key(key: gdk::Key) -> bool {
    use gdk::Key;
    [
        Key::Shift_L,
        Key::Shift_R,
        Key::Control_L,
        Key::Control_R,
        Key::Alt_L,
        Key::Alt_R,
        Key::Meta_L,
        Key::Meta_R,
        Key::Super_L,
        Key::Super_R,
        Key::Hyper_L,
        Key::Hyper_R,
        Key::ISO_Level3_Shift,
        Key::Caps_Lock,
        Key::Num_Lock,
    ]
    .contains(&key)
}

#[cfg(not(test))]
fn inhibit_system_shortcuts(toplevel: &gdk::Toplevel, inhibit: bool) {
    if inhibit {
        toplevel.inhibit_system_shortcuts(None::<&gdk::Event>);
    } else {
        toplevel.restore_system_shortcuts();
    }
}

#[cfg(test)]
thread_local! {
    static INHIBITED: Cell<bool> = const { Cell::new(false) };
}

/// The test app has no .desktop file, so GNOME would ask on every recording and its prompt would
/// take the keyboard from the next test; tests read the request instead (MC-80 runs the real one).
#[cfg(test)]
fn inhibit_system_shortcuts(_toplevel: &gdk::Toplevel, inhibit: bool) {
    INHIBITED.with(|inhibited| inhibited.set(inhibit));
}

#[cfg(test)]
pub(crate) fn system_shortcuts_inhibited() -> bool {
    INHIBITED.with(Cell::get)
}

/// A shortcut being written; `false` when it was refused.
pub type Write = Pin<Box<dyn Future<Output = bool>>>;

/// What the offer's buttons write, and the scan that redraws the row afterwards; injected so a
/// test can press *Use* or *Take* without touching the desktop (TASK-3.2.2-R2).
#[derive(Clone)]
pub struct ShortcutActions {
    pub use_offered: Rc<dyn Fn(&str) -> Write>,
    pub take: Rc<dyn Fn(&shortcuts::Holder) -> Write>,
    pub rescan: Rc<dyn Fn() -> Pin<Box<dyn Future<Output = shortcuts::Scan>>>>,
    /// KDE only: whether KGlobalAccel can hold this accelerator.
    pub accepts: Option<fn(&str) -> bool>,
}

impl ShortcutActions {
    /// Chosen by the session: KGlobalAccel on KDE, the extension's schema elsewhere.
    #[cfg_attr(not(feature = "kde"), allow(unused_variables))]
    pub fn for_session(bus: &zbus::Connection) -> Self {
        #[cfg(feature = "kde")]
        if coppy_desktop::desktop::is_kde(&std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default())
        {
            return shortcuts::kde::actions(bus);
        }
        Self::system()
    }

    fn system() -> Self {
        Self {
            use_offered: Rc::new(|accelerator| {
                Box::pin(std::future::ready(shortcuts::use_offered_system(
                    accelerator,
                )))
            }),
            take: Rc::new(|holder| {
                Box::pin(std::future::ready(shortcuts::take_from_system(holder)))
            }),
            rescan: Rc::new(|| Box::pin(shortcuts::system_async())),
            accepts: None,
        }
    }
}

#[allow(dead_code)] // display tests and SCR-06 (TASK-3.3.1) read these
#[derive(Clone)]
pub struct ShortcutRow {
    row: adw::ActionRow,
    button: gtk4::Button,
    label: gtk4::ShortcutLabel,
    title: String,
    /// What the label shows when recording ends without a new shortcut.
    shown: Rc<RefCell<String>>,
    recording: Rc<Cell<bool>>,
    /// The subtitle the recording hint covers, put back when recording ends.
    subtitle_before: Rc<RefCell<Option<String>>>,
    on_recorded: RecordedSlot,
}

/// How GTK labels an accelerator ("<Alt>v" → "Alt+V"); the string itself when it cannot parse it.
fn accelerator_label(accelerator: &str) -> String {
    gtk4::accelerator_parse(accelerator)
        .map(|(key, modifiers)| gtk4::accelerator_get_label(key, modifiers).to_string())
        .unwrap_or_else(|| accelerator.to_string())
}

#[allow(dead_code)]
impl ShortcutRow {
    /// Welcome's row: the popup shortcut, `Alt+V` by default.
    pub fn new(accelerator: &str) -> Self {
        Self::with_title(&gettext("Open"), "<Alt>v", accelerator)
    }

    /// `default` is what BackSpace while recording puts back.
    pub fn with_title(title: &str, default: &str, accelerator: &str) -> Self {
        // A holder's name is plain text: a name carrying `&` or `<b>` must show as typed
        // (TASK-3.2.2-R1).
        let row = adw::ActionRow::builder().title(title).build();
        row.set_use_markup(false);
        let button = gtk4::Button::new();
        button.set_valign(gtk4::Align::Center);
        button.set_tooltip_text(Some(&gettext("Record a shortcut")));
        let label = gtk4::ShortcutLabel::new(accelerator);
        button.set_child(Some(&label));
        row.add_suffix(&button);
        row.set_activatable_widget(Some(&button));

        let recording = Rc::new(Cell::new(false));
        let on_recorded: RecordedSlot = Rc::new(RefCell::new(None));
        let shown = Rc::new(RefCell::new(accelerator.to_string()));
        let this = Self {
            row,
            button: button.clone(),
            label: label.clone(),
            title: title.to_string(),
            shown,
            recording: recording.clone(),
            subtitle_before: Rc::new(RefCell::new(None)),
            on_recorded: on_recorded.clone(),
        };
        this.name_button(accelerator);

        {
            let this = this.clone();
            button.connect_clicked(move |button| {
                this.start_recording();
                button.grab_focus();
            });
        }

        let controller = gtk4::EventControllerKey::new();
        controller.set_propagation_phase(gtk4::PropagationPhase::Capture);
        {
            let this = this.clone();
            let default = default.to_string();
            controller.connect_key_pressed(move |_, key, _, modifiers| {
                if !this.recording.get() {
                    return gtk4::glib::Propagation::Proceed;
                }
                // Escape only cancels: it must not also close the dialog the row sits in.
                if key == gdk::Key::Escape {
                    this.cancel_recording();
                    return gtk4::glib::Propagation::Stop;
                }
                if key == gdk::Key::BackSpace {
                    this.stop_recording();
                    this.record(default.clone());
                    return gtk4::glib::Propagation::Stop;
                }
                let modifiers = modifiers
                    & (gdk::ModifierType::SHIFT_MASK
                        | gdk::ModifierType::CONTROL_MASK
                        | gdk::ModifierType::ALT_MASK
                        | gdk::ModifierType::SUPER_MASK);
                // Alt, then Shift on the way to Alt+Shift+K: the Shift press is not the shortcut.
                // Tab moves on, and leaving the button cancels.
                if is_modifier_key(key) || matches!(key, gdk::Key::Tab | gdk::Key::ISO_Left_Tab) {
                    return gtk4::glib::Propagation::Proceed;
                }
                // A bare key (and Fn, which never reaches the app, with an F-key) is no shortcut.
                if modifiers.is_empty() {
                    this.set_subtitle(Some(&gettext(
                        "Hold Ctrl, Alt, Shift or Super with the key",
                    )));
                    return gtk4::glib::Propagation::Stop;
                }
                let accelerator = gtk4::accelerator_name(key, modifiers);
                this.stop_recording();
                this.record(accelerator.to_string());
                gtk4::glib::Propagation::Stop
            });
        }
        button.add_controller(controller);

        let focus = gtk4::EventControllerFocus::new();
        {
            let this = this.clone();
            focus.connect_leave(move |_| {
                // GTK clears `is-active` before the focus leaves, so this tells a move within the
                // window from GNOME's shortcut-inhibit prompt taking the keyboard.
                let window_active = this
                    .button
                    .root()
                    .and_downcast::<gtk4::Window>()
                    .is_some_and(|window| window.is_active());
                if this.recording.get() && window_active {
                    this.cancel_recording();
                }
            });
        }
        button.add_controller(focus);

        // A click on blank space or the title bar moves no focus, so `leave` never fires; the
        // dialog (or the window) watches presses and cancels one outside the button (TASK-3.2.2-R4).
        // Live, presses inside an `AdwDialog` never reached its window's controllers.
        let watching = Rc::new(Cell::new(false));
        {
            let this = this.clone();
            button.connect_map(move |button| {
                let Some(root) = button.root() else { return };
                if watching.replace(true) {
                    return;
                }
                let watch = gtk4::EventControllerLegacy::new();
                watch.set_propagation_phase(gtk4::PropagationPhase::Capture);
                let this = this.clone();
                watch.connect_event(move |_, event| {
                    if event.event_type() == gdk::EventType::ButtonPress {
                        if let (Some((x, y)), Some(root)) = (event.position(), this.button.root()) {
                            let (dx, dy) = root.surface_transform();
                            this.press_at(x - dx, y - dy);
                        }
                    }
                    gtk4::glib::Propagation::Proceed
                });
                let watched = button
                    .ancestor(adw::Dialog::static_type())
                    .unwrap_or_else(|| root.clone().upcast());
                watched.add_controller(watch);
            });
        }
        this
    }

    /// The button says what it waits for and the subtitle how to get out (TASK-3.2.2-R3); a blank
    /// button read as broken.
    fn start_recording(&self) {
        if !self.recording.replace(true) {
            *self.subtitle_before.borrow_mut() =
                Some(self.row.subtitle().unwrap_or_default().to_string());
        }
        // Alt+Space would also open the desktop's window menu; GNOME asks the user once.
        if let Some(toplevel) = self.toplevel() {
            inhibit_system_shortcuts(&toplevel, true);
        }
        let waiting = gettext("Press a shortcut…");
        self.label.set_disabled_text(&waiting);
        self.label.set_accelerator("");
        // The button's label change is what announces the state (§13 item 1).
        self.button
            .update_property(&[gtk4::accessible::Property::Label(&format!(
                "{}: {waiting}",
                self.title
            ))]);
        self.set_subtitle(Some(&gettext(
            "Esc cancels, Backspace restores the default",
        )));
    }

    /// A press in the window at `x`, `y` (window coordinates) that misses the button cancels a
    /// recording.
    pub(crate) fn press_at(&self, x: f64, y: f64) {
        if !self.recording.get() {
            return;
        }
        let Some(root) = self.button.root() else {
            return;
        };
        let on_button = root
            .pick(x, y, gtk4::PickFlags::DEFAULT)
            .is_some_and(|w| w == self.button || w.is_ancestor(&self.button));
        if !on_button {
            self.cancel_recording();
        }
    }

    fn toplevel(&self) -> Option<gdk::Toplevel> {
        self.button
            .native()?
            .surface()?
            .downcast::<gdk::Toplevel>()
            .ok()
    }

    fn stop_recording(&self) {
        self.recording.set(false);
        if let Some(toplevel) = self.toplevel() {
            inhibit_system_shortcuts(&toplevel, false);
        }
        self.label.set_disabled_text("");
        if let Some(subtitle) = self.subtitle_before.borrow_mut().take() {
            self.set_subtitle((!subtitle.is_empty()).then_some(subtitle.as_str()));
        }
    }

    fn cancel_recording(&self) {
        self.stop_recording();
        let shown = self.shown.borrow().clone();
        self.set_accelerator(&shown);
    }

    /// Shows `accelerator`, hands it to the owner, and leaves it to the owner to refuse it by
    /// calling `set_accelerator` with what is stored.
    fn record(&self, accelerator: String) {
        self.set_accelerator(&accelerator);
        let callback = self.on_recorded.borrow().clone();
        if let Some(callback) = callback {
            callback(self, accelerator);
        }
    }

    fn name_button(&self, accelerator: &str) {
        let shown = match accelerator {
            "" => gettext("Record a shortcut"),
            _ => accelerator_label(accelerator),
        };
        self.button
            .update_property(&[gtk4::accessible::Property::Label(&format!(
                "{}: {shown}",
                self.title
            ))]);
    }

    pub fn widget(&self) -> &adw::ActionRow {
        &self.row
    }

    pub fn button(&self) -> &gtk4::Button {
        &self.button
    }

    pub fn set_accelerator(&self, accelerator: &str) {
        *self.shown.borrow_mut() = accelerator.to_string();
        // A shortcut without a key would leave a blank button.
        self.label.set_disabled_text(&gettext("Record a shortcut"));
        self.label.set_accelerator(accelerator);
        self.name_button(accelerator);
    }

    /// The callback gets the row itself, so it need not keep one (the row owns the callback).
    pub fn connect_recorded_in(&self, callback: Recorded) {
        *self.on_recorded.borrow_mut() = Some(callback);
    }

    pub fn clear_recorded(&self) {
        *self.on_recorded.borrow_mut() = None;
    }

    pub fn set_subtitle(&self, text: Option<&str>) {
        self.row.set_subtitle(text.unwrap_or(""));
        // 0 is libadwaita's "no limit"; -1 trips an assertion (TASK-3.2.2-R1).
        self.row.set_subtitle_lines(0);
    }

    pub fn is_recording(&self) -> bool {
        self.recording.get()
    }
}

/// The desktop-owned popup shortcut's row with its offer line (C-047): who holds the
/// accelerator, one button to move away and one *Take* per holder (§15 item 8, §16.4 item 3).
/// Welcome and Preferences draw it the same way.
#[derive(Clone)]
pub struct OpenShortcut {
    row: ShortcutRow,
    offer: gtk4::FlowBox,
    actions: ShortcutActions,
    missing_text: String,
    dim_when_missing: bool,
    /// The last scan's accelerator, put back when a recording is refused.
    live: Rc<RefCell<String>>,
    generation: Rc<Cell<u64>>,
    /// A write is on its way: the row takes no other until the scan after it.
    writing: Rc<Cell<bool>>,
}

impl OpenShortcut {
    pub fn new(
        row: ShortcutRow,
        actions: ShortcutActions,
        missing_text: String,
        dim_when_missing: bool,
    ) -> Self {
        // The offer sits on its own line under the row; as row suffixes it squeezed the title to
        // one character per line.
        let offer = gtk4::FlowBox::builder()
            .selection_mode(gtk4::SelectionMode::None)
            .column_spacing(6)
            .row_spacing(6)
            .margin_top(6)
            .visible(false)
            .build();
        let missing_text = match actions.accepts {
            Some(_) => crate::banner::copy(&crate::banner::Condition::KdeScriptMissing),
            None => missing_text,
        };
        let live = Rc::new(RefCell::new(row.shown.borrow().clone()));
        Self {
            row,
            offer,
            actions,
            missing_text,
            dim_when_missing,
            live,
            generation: Rc::new(Cell::new(0)),
            writing: Rc::new(Cell::new(false)),
        }
    }

    pub fn row(&self) -> &ShortcutRow {
        &self.row
    }

    pub fn offer(&self) -> &gtk4::FlowBox {
        &self.offer
    }

    /// A recording on the row is the user's own choice: it is written as the popup shortcut and
    /// the row is redrawn from a fresh scan, which names any holder (§15 item 8).
    pub fn write_recordings(&self) {
        let this = self.clone();
        self.row.connect_recorded_in(Rc::new(move |_, accelerator| {
            if this
                .actions
                .accepts
                .is_some_and(|accepts| !accepts(&accelerator))
            {
                this.row.set_accelerator(&this.live.borrow());
                this.row.set_subtitle(Some(&gettext(
                    "This key cannot open Coppy on this desktop. Try another one.",
                )));
                return;
            }
            this.write(
                (this.actions.use_offered)(&accelerator),
                "the recorded popup shortcut could not be written",
            );
        }));
    }

    #[cfg(test)]
    pub fn record(&self, accelerator: &str) {
        self.row.record(accelerator.to_string());
    }

    /// Draws the row from a scan; no holder, no offer.
    pub fn set_scan(&self, scan: shortcuts::Scan) {
        if let Some(accelerator) = scan.popup_shortcut.as_deref() {
            self.row.set_accelerator(accelerator);
            *self.live.borrow_mut() = accelerator.to_string();
        }
        let dimmed = self.dim_when_missing && scan.popup_shortcut.is_none();
        self.row
            .widget()
            .set_sensitive(!dimmed && !self.writing.get());
        while let Some(child) = self.offer.first_child() {
            self.offer.remove(&child);
        }
        if scan.holders.is_empty() {
            self.row.set_subtitle(
                scan.popup_shortcut
                    .is_none()
                    .then_some(self.missing_text.as_str()),
            );
            self.offer.set_visible(false);
            return;
        }
        let names: Vec<String> = scan
            .holders
            .iter()
            .map(|holder| format!("“{}”", holder.name))
            .collect();
        tracing::debug!(
            "the popup shortcut {:?} is held by {}",
            scan.popup_shortcut,
            names.join(", ")
        );
        self.row.set_subtitle(Some(
            &gettext("Used by {}").replace("{}", &names.join(", ")),
        ));
        let use_offered = offer_button(&gettext("Use Alt+Shift+V"));
        let this = self.clone();
        use_offered.connect_clicked(move |_| {
            this.write(
                (this.actions.use_offered)(shortcuts::OFFERED_SHORTCUT),
                "the offered popup shortcut was refused",
            );
        });
        self.offer.append(&use_offered);
        for holder in scan.holders {
            let take = offer_button(&gettext("Take it from “{}”").replace("{}", &holder.name));
            let this = self.clone();
            take.connect_clicked(move |_| {
                this.write(
                    (this.actions.take)(&holder),
                    "taking the popup shortcut was refused",
                );
            });
            self.offer.append(&take);
        }
        self.offer.set_visible(true);
    }

    /// The desktop may answer late: the window stays usable, and the row waits for the scan that follows,
    /// after a refusal too, because it names who holds the key.
    fn write(&self, work: Write, refused: &'static str) {
        self.writing.set(true);
        // A scan from before the write would draw the old key.
        self.generation.set(self.generation.get() + 1);
        let had_focus = self.row.button().has_focus();
        self.row.widget().set_sensitive(false);
        self.offer.set_sensitive(false);
        let this = self.clone();
        gtk4::glib::MainContext::ref_thread_default().spawn_local(async move {
            if !work.await {
                tracing::warn!("{refused}");
            }
            this.writing.set(false);
            let scan = this.newest_scan().await;
            this.offer.set_sensitive(true);
            if let Some(scan) = scan {
                this.set_scan(scan);
            }
            if had_focus {
                this.row.button().grab_focus();
            }
        });
    }

    /// Two quick presses start two scans that may finish in either order; only the newest draws.
    pub fn rescan(&self) {
        let this = self.clone();
        gtk4::glib::MainContext::ref_thread_default().spawn_local(async move {
            if let Some(scan) = this.newest_scan().await {
                this.set_scan(scan);
            }
        });
    }

    async fn newest_scan(&self) -> Option<shortcuts::Scan> {
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        let scan = (self.actions.rescan)().await;
        (self.generation.get() == generation).then_some(scan)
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
