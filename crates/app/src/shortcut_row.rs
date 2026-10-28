//! The shortcut recorder row shared by Welcome and Preferences (TASK-3.2.2, reused by
//! TASK-3.3.1). It is a stock `AdwActionRow`; nothing here is app-styled.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::gdk;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;

type Recorded = Rc<dyn Fn(String)>;
type RecordedSlot = Rc<RefCell<Option<Recorded>>>;

#[allow(dead_code)] // display tests and SCR-06 (TASK-3.3.1) read these
#[derive(Clone)]
pub struct ShortcutRow {
    row: adw::ActionRow,
    button: gtk4::Button,
    label: gtk4::ShortcutLabel,
    recording: Rc<Cell<bool>>,
    on_recorded: RecordedSlot,
}

#[allow(dead_code)]
impl ShortcutRow {
    pub fn new(accelerator: &str) -> Self {
        // A holder's name is plain text: a name carrying `&` or `<b>` must show as typed
        // (TASK-3.2.2-R1).
        let row = adw::ActionRow::builder().title("Open").build();
        row.set_use_markup(false);
        let button = gtk4::Button::new();
        button.set_valign(gtk4::Align::Center);
        button.set_tooltip_text(Some("Record a shortcut"));
        button.update_property(&[gtk4::accessible::Property::Label(&format!(
            "Open the popup, {accelerator}"
        ))]);
        let label = gtk4::ShortcutLabel::new(accelerator);
        button.set_child(Some(&label));
        row.add_suffix(&button);
        row.set_activatable_widget(Some(&button));

        let recording = Rc::new(Cell::new(false));
        let on_recorded: RecordedSlot = Rc::new(RefCell::new(None));

        {
            let recording = recording.clone();
            let label = label.clone();
            let button_for_focus = button.clone();
            button.connect_clicked(move |_| {
                recording.set(true);
                label.set_accelerator("Press a key…");
                button_for_focus.grab_focus();
            });
        }

        let controller = gtk4::EventControllerKey::new();
        controller.set_propagation_phase(gtk4::PropagationPhase::Capture);
        {
            let recording = recording.clone();
            let label = label.clone();
            let on_recorded = on_recorded.clone();
            controller.connect_key_pressed(move |_, key, _, modifiers| {
                if !recording.get() {
                    return gtk4::glib::Propagation::Proceed;
                }
                if key == gdk::Key::Escape {
                    recording.set(false);
                    label.set_accelerator("Click to record");
                    return gtk4::glib::Propagation::Stop;
                }
                if key == gdk::Key::BackSpace {
                    recording.set(false);
                    label.set_accelerator("");
                    if let Some(callback) = on_recorded.borrow().as_ref() {
                        callback(String::new());
                    }
                    return gtk4::glib::Propagation::Stop;
                }
                let modifiers = modifiers
                    & (gdk::ModifierType::SHIFT_MASK
                        | gdk::ModifierType::CONTROL_MASK
                        | gdk::ModifierType::ALT_MASK
                        | gdk::ModifierType::SUPER_MASK);
                if modifiers.is_empty() {
                    return gtk4::glib::Propagation::Proceed;
                }
                let accelerator = gtk4::accelerator_name(key, modifiers);
                recording.set(false);
                label.set_accelerator(&accelerator);
                if let Some(callback) = on_recorded.borrow().as_ref() {
                    callback(accelerator.to_string());
                }
                gtk4::glib::Propagation::Stop
            });
        }
        button.add_controller(controller);

        Self {
            row,
            button,
            label,
            recording,
            on_recorded,
        }
    }

    pub fn widget(&self) -> &adw::ActionRow {
        &self.row
    }

    pub fn button(&self) -> &gtk4::Button {
        &self.button
    }

    pub fn set_accelerator(&self, accelerator: &str) {
        self.label.set_accelerator(accelerator);
        self.button
            .update_property(&[gtk4::accessible::Property::Label(&format!(
                "Open the popup, {accelerator}"
            ))]);
    }

    pub fn connect_recorded(&self, callback: Recorded) {
        *self.on_recorded.borrow_mut() = Some(callback);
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
