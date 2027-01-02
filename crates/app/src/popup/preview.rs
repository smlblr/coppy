//! SCR-02 Preview pane: toolbar, body kinds, metadata grid and auto-open state (TASK-2.3.4).

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use coppy_core::richtext;
use coppy_core::store::{ContentKinds, Summary};
use coppy_desktop::popup::SlideOutcome;
use coppy_desktop::store_worker::StoreReaderHandle;
use gettextrs::{gettext, pgettext};
use gtk4::gdk;
use gtk4::gio;
use gtk4::glib;
use gtk4::pango;
use gtk4::prelude::*;

/// Default width of the preview pane in logical pixels.
pub const PREVIEW_DEFAULT_WIDTH: i32 = 400;
/// Minimum width of the preview pane in logical pixels.
pub const PREVIEW_MIN_WIDTH: i32 = 200;

/// `sizes.preview-toolbar-button` (TASK-2.3.4-R8); the glyph inside is `.preview-toolbar-button image`.
pub const TOOLBAR_BUTTON_SIZE: i32 = 28;

/// The widest the pane may be dragged: what the work area leaves beside the list and divider,
/// twice the default when the monitor is unknown (TASK-2.3.4-R4).
pub fn preview_width_bound(work_width: Option<i32>, list_width: i32, divider: i32) -> i32 {
    work_width
        .map(|work| work - list_width - divider)
        .unwrap_or(2 * PREVIEW_DEFAULT_WIDTH)
        .max(PREVIEW_MIN_WIDTH)
}

pub fn clamp_preview_width(requested: i32, bound: i32) -> i32 {
    requested.clamp(PREVIEW_MIN_WIDTH, bound.max(PREVIEW_MIN_WIDTH))
}

/// The window-width change a drag owes the shell: summed per motion, taken once per frame.
#[derive(Debug, Default)]
pub struct DeltaAccumulator(std::cell::Cell<i32>);

impl DeltaAccumulator {
    pub fn add(&self, delta: i32) {
        self.0.set(self.0.get() + delta);
    }

    pub fn get(&self) -> i32 {
        self.0.get()
    }

    pub fn take(&self) -> i32 {
        self.0.replace(0)
    }
}

/// *Copy text*'s key (TASK-2.3.4-R7): Ctrl+Alt+⟨letter⟩ is no select chord (§5.10).
pub const COPY_TEXT_KEY_LABEL: &str = "Ctrl+Alt+C";

/// An accelerator string as the footer writes its hints ("<Alt>BackSpace" → "Alt+Backspace");
/// the string itself when GTK cannot parse it.
pub fn accel_label(accel: &str) -> String {
    gtk4::accelerator_parse(accel)
        .map(|(key, mods)| {
            let (modifiers, key) = super::footer::accel_parts(key, mods);
            format!("{modifiers}{key}")
        })
        .unwrap_or_else(|| accel.to_string())
}

/// Maccy's "Press {pinKey} to pin." pattern with the key filled in.
pub fn shortcut_tooltip(template: &str, placeholder: &str, key: &str) -> String {
    template.replace(placeholder, key)
}

/// The side on which the preview pane is placed relative to the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewSide {
    Right,
    Left,
}

/// The kind of content shown in the preview body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyKind {
    Image,
    FileList,
    Text,
}

/// Display mode for text items depending on size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextDisplayMode {
    Label,
    TextView,
}

/// Decides whether the pane opens on the right or left, and whether client-side window resize is needed.
pub fn decide_side(outcome: Option<SlideOutcome>) -> (PreviewSide, bool) {
    match outcome {
        Some(SlideOutcome::Right) => (PreviewSide::Right, false),
        Some(SlideOutcome::Left) => (PreviewSide::Left, false),
        Some(SlideOutcome::NoWindow) | Some(SlideOutcome::Failed) | None => {
            (PreviewSide::Right, true)
        }
    }
}

/// `placement.js` `POINTER_OFFSET`: the cursor mode puts the window's corner this far from the pointer.
const POINTER_OFFSET: i32 = 16;

/// A monitor's `(x, y, width, height)` in logical pixels.
pub type MonitorRect = (i32, i32, i32, i32);

/// The side `computeSlide` will give the pane, worked out from the same inputs `placement.js` places
/// the popup with, so the pane can be laid out before the bridge answers (C-078). `None` when an
/// input the app does not have decides it (the paste target's window, an unknown pointer).
/// `work_areas` are the bridge's, matched to a monitor by their centre; a monitor without one
/// (an older extension) is its own work area.
pub fn predicted_preview_side(
    request: &coppy_desktop::popup::PresentRequest,
    pointer: Option<(i32, i32)>,
    width: i32,
    extra: i32,
    monitors: &[MonitorRect],
    work_areas: &[MonitorRect],
) -> Option<PreviewSide> {
    use coppy_desktop::popup::PopupPosition;
    let containing = |p: (i32, i32)| {
        monitors
            .iter()
            .find(|&&(x, y, w, h)| p.0 >= x && p.0 < x + w && p.1 >= y && p.1 < y + h)
    };
    let chosen = |screen: u32| match screen {
        0 => pointer.and_then(containing),
        n => monitors.get(n as usize - 1),
    };
    let work_area = |&(x, y, w, h): &MonitorRect| {
        work_areas
            .iter()
            .copied()
            .find(|&(wx, wy, ww, wh)| {
                let (cx, cy) = (wx + ww / 2, wy + wh / 2);
                cx >= x && cx < x + w && cy >= y && cy < y + h
            })
            .unwrap_or((x, y, w, h))
    };
    let (left, (wx, _, ww, _)) = match request.position {
        PopupPosition::PanelIcon => (request.anchor.0, work_area(containing(request.anchor)?)),
        PopupPosition::Cursor => {
            let p = pointer?;
            (p.0 + POINTER_OFFSET, work_area(containing(p)?))
        }
        PopupPosition::Center => {
            let wa = work_area(chosen(request.screen)?);
            (wa.0 + (wa.2 - width) / 2, wa)
        }
        PopupPosition::LastPosition => {
            let wa = work_area(chosen(request.screen)?);
            (
                wa.0 + (request.rel.0 * f64::from(wa.2) - f64::from(width) / 2.0).round() as i32,
                wa,
            )
        }
        PopupPosition::Window => return None,
    };
    let right_edge = wx + ww;
    // The window is kept in its work area; the pane goes right only if the widened frame still fits.
    let x = left.min(right_edge - width).max(wx);
    Some(if x + width + extra <= right_edge {
        PreviewSide::Right
    } else {
        PreviewSide::Left
    })
}

/// Decides which body kind to display based on content kinds.
pub fn choose_body_kind(kinds: &ContentKinds) -> BodyKind {
    if kinds.image {
        BodyKind::Image
    } else if kinds.files {
        BodyKind::FileList
    } else {
        BodyKind::Text
    }
}

/// Decides which body kind to display based on available MIME types (unit testing helper).
#[allow(dead_code)]
pub fn choose_body_kind_from_types(mime_types: &[&str]) -> BodyKind {
    let has_image = mime_types
        .iter()
        .any(|m| m.starts_with("image/") && *m != "image/x-icon");
    if has_image {
        return BodyKind::Image;
    }
    let has_uri = mime_types.contains(&"text/uri-list");
    if has_uri {
        return BodyKind::FileList;
    }
    BodyKind::Text
}

/// Chooses the text MIME type with priority: plain > html > rtf.
#[allow(dead_code)]
pub fn choose_text_mime_type(mime_types: &[&str]) -> Option<&'static str> {
    if mime_types
        .iter()
        .any(|m| *m == "text/plain;charset=utf-8" || *m == "text/plain")
    {
        Some("text/plain")
    } else if mime_types.contains(&"text/html") {
        Some("text/html")
    } else if mime_types
        .iter()
        .any(|m| *m == "text/rtf" || *m == "application/rtf")
    {
        Some("text/rtf")
    } else {
        None
    }
}

/// Decides whether a text of `byte_len` uses a simple wrapping label or a scrolling text view.
pub fn decide_text_display_mode(byte_len: usize) -> TextDisplayMode {
    if byte_len >= 1000 {
        TextDisplayMode::TextView
    } else {
        TextDisplayMode::Label
    }
}

/// Decodes percent-encoded `file://` URIs and filters comments/blank lines in a `text/uri-list`.
pub fn decode_uri_list(uri_list: &str) -> String {
    let mut paths = Vec::new();
    for line in uri_list.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("file://") {
            paths.push(percent_decode(rest));
        } else {
            paths.push(trimmed.to_string());
        }
    }
    paths.join("\n")
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h1), Some(h2)) = (from_hex(bytes[i + 1]), from_hex(bytes[i + 2])) {
                decoded.push((h1 << 4) | h2);
                i += 3;
                continue;
            }
        }
        decoded.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

fn from_hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Formats image dimensions as "W×H" with the multiplication sign (U+00D7).
pub fn format_dimensions(width: u32, height: u32) -> String {
    format!("{width}×{height}")
}

/// Formats copy count: plain integer below 10,000, formatted with grouping separator from 10,000 up.
pub fn format_copies(copies: u64, grouping_separator: &str) -> String {
    if copies < 10_000 {
        format!("{copies}")
    } else {
        let s = copies.to_string();
        let mut out = String::new();
        let len = s.len();
        for (idx, ch) in s.chars().enumerate() {
            if idx > 0 && (len - idx).is_multiple_of(3) {
                out.push_str(grouping_separator);
            }
            out.push(ch);
        }
        out
    }
}

/// Formats date from Unix milliseconds using GLib DateTime and a strftime pattern.
pub fn format_date_ms(epoch_ms: i64, format_pattern: &str) -> String {
    let secs = epoch_ms / 1000;
    if let Ok(dt) = glib::DateTime::from_unix_local(secs) {
        format_date_time(&dt, format_pattern)
    } else if let Ok(dt) = glib::DateTime::now_local() {
        format_date_time(&dt, format_pattern)
    } else {
        String::new()
    }
}

/// Formats a glib::DateTime using the given strftime pattern.
pub fn format_date_time(dt: &glib::DateTime, format_pattern: &str) -> String {
    dt.format(format_pattern)
        .map(|s| s.to_string())
        .unwrap_or_default()
}

/// Maximum dimension along any axis for image preview (4096 px).
pub const MAX_PREVIEW_DIMENSION: u32 = 4096;

/// Maximum pixels for image preview (16 MP / 64 MB RGBA memory budget under §14).
pub const MAX_PREVIEW_PIXELS: u64 = 4096 * 4096;

/// Maximum characters displayed in text preview before truncation.
pub const MAX_TEXT_PREVIEW_CHARS: usize = 50_000;

/// Returns true if image dimensions exceed the preview memory budget.
pub fn exceeds_pixel_cap(width: u32, height: u32) -> bool {
    width > MAX_PREVIEW_DIMENSION
        || height > MAX_PREVIEW_DIMENSION
        || (width as u64 * height as u64) > MAX_PREVIEW_PIXELS
}

/// Cuts a preview text to at most `max_bytes` on a character boundary (`String::truncate`
/// panics inside a multibyte character — TASK-2.3.4-R2).
pub fn cut_text_preview(mut text: String, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text.push_str("\n…");
    text
}

/// Whether the image bytes may be handed to the decoder: only PNG and JPEG whose header
/// dimensions were read and fit the cap. The decoder picks its format from the bytes, not
/// the stored MIME type, so anything else is refused (fail closed — TASK-2.3.4-R2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageDecision {
    Decode { width: u32, height: u32 },
    TooLarge { width: u32, height: u32 },
    Refused,
}

pub fn decide_image_decode(bytes: &[u8]) -> ImageDecision {
    let dims = read_png_dimensions(bytes).or_else(|| read_jpeg_dimensions(bytes));
    match dims {
        Some((width, height)) if width == 0 || height == 0 => ImageDecision::Refused,
        Some((width, height)) if exceeds_pixel_cap(width, height) => {
            ImageDecision::TooLarge { width, height }
        }
        Some((width, height)) => ImageDecision::Decode { width, height },
        None => ImageDecision::Refused,
    }
}

/// The bytes to hand to the decoder for an image `decide_image_decode` accepted. A PNG is rebuilt
/// from the chunks that draw it: text and unknown chunks can unpack to gigabytes behind a small
/// header (C-095). `None` when its chunks do not add up.
pub fn decoder_input(bytes: Vec<u8>) -> Option<Vec<u8>> {
    const SIGNATURE: usize = 8;
    /// Colour profile and orientation: one each, and no larger than a real one.
    const SMALL_CHUNK: usize = 64 * 1024;
    if read_png_dimensions(&bytes).is_none() {
        return Some(bytes);
    }
    let mut out = Vec::with_capacity(bytes.len());
    out.extend_from_slice(&bytes[..SIGNATURE]);
    let mut once: Vec<[u8; 4]> = Vec::new();
    let mut rest = &bytes[SIGNATURE..];
    loop {
        let (length, kind) = (rest.first_chunk::<4>()?, rest.get(4..8)?);
        let length = u32::from_be_bytes(*length) as usize;
        let kind: [u8; 4] = kind.try_into().ok()?;
        // Length, type and checksum around the data.
        let chunk = rest.get(..length.checked_add(12)?)?;
        let keep = match &kind {
            b"IDAT" | b"IEND" => true,
            b"IHDR" | b"PLTE" | b"tRNS" | b"gAMA" | b"cHRM" | b"sRGB" | b"cICP" | b"sBIT"
            | b"pHYs" | b"iCCP" | b"eXIf" => length <= SMALL_CHUNK && !once.contains(&kind),
            _ => false,
        };
        if keep {
            out.extend_from_slice(chunk);
            if &kind != b"IDAT" {
                once.push(kind);
            }
        }
        if &kind == b"IEND" {
            return Some(out);
        }
        rest = &rest[chunk.len()..];
    }
}

/// Extract JPEG dimensions from Start of Frame (SOF) marker if present.
pub fn read_jpeg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }
    // Strict walk to the first SOF, the one libjpeg uses: a lost sync or a scan before any frame
    // header fails closed (Phase-2.3 security review: a TEM marker hid a large SOF).
    let mut i = 2;
    while i + 1 < bytes.len() {
        if bytes[i] != 0xFF {
            return None;
        }
        // A marker may be preceded by any number of 0xFF fill bytes (ITU T.81 B.1.1.2).
        if bytes[i + 1] == 0xFF {
            i += 1;
            continue;
        }
        let marker = bytes[i + 1];
        i += 2;
        match marker {
            0x01 | 0xD0..=0xD7 => continue,
            0x00 | 0xD8 | 0xD9 | 0xDA => return None,
            _ => {}
        }
        if i + 2 > bytes.len() {
            return None;
        }
        let len = u16::from_be_bytes([bytes[i], bytes[i + 1]]) as usize;
        if len < 2 || i + len > bytes.len() {
            return None;
        }
        // SOF markers (SOF0..SOF3, SOF5..SOF7, SOF9..SOF11, SOF13..SOF15)
        if matches!(marker, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF) {
            if len >= 7 {
                let height = u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]) as u32;
                let width = u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]) as u32;
                return Some((width, height));
            }
            return None;
        }
        i += len;
    }
    None
}

/// At most one image decode in flight; the slot frees itself when the guard drops.
#[derive(Clone)]
pub(super) struct DecodeSlot(async_channel::Sender<()>, async_channel::Receiver<()>);

impl Default for DecodeSlot {
    fn default() -> Self {
        let (tx, rx) = async_channel::bounded(1);
        Self(tx, rx)
    }
}

pub(super) struct SlotGuard(async_channel::Receiver<()>);

impl Drop for SlotGuard {
    fn drop(&mut self) {
        let _ = self.0.try_recv();
    }
}

impl DecodeSlot {
    pub(super) async fn acquire(&self) -> Option<SlotGuard> {
        self.0.send(()).await.ok()?;
        Some(SlotGuard(self.1.clone()))
    }
}

/// Extract PNG dimensions from the IHDR chunk if present.
/// Runs `work` on a named worker thread and awaits its result on the GLib main context.
pub(super) async fn off_thread<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    let (tx, rx) = async_channel::bounded(1);
    std::thread::Builder::new()
        .name("coppy-preview".to_string())
        .spawn(move || {
            let _ = tx.send_blocking(work());
        })
        .ok()?;
    rx.recv().await.ok()
}

pub fn read_png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() >= 24 && &bytes[0..8] == b"\x89PNG\r\n\x1a\n" && &bytes[12..16] == b"IHDR" {
        let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        Some((width, height))
    } else {
        None
    }
}

/// State tracking for automatic preview opening.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AutoOpenState {
    pub enabled: bool,
    pub hand_closed: bool,
    pub active_item_id: Option<i64>,
}

impl AutoOpenState {
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            hand_closed: false,
            active_item_id: None,
        }
    }

    pub fn on_popup_shown(&mut self, selected_id: Option<i64>) -> bool {
        self.hand_closed = false;
        self.active_item_id = selected_id;
        self.enabled && selected_id.is_some()
    }

    pub fn on_selection_changed(&mut self, new_id: Option<i64>, is_open: bool) -> bool {
        self.active_item_id = new_id;
        if is_open || self.hand_closed || !self.enabled {
            false
        } else {
            new_id.is_some()
        }
    }

    pub fn on_hand_close(&mut self) {
        self.hand_closed = true;
    }

    pub fn on_footer_hover_close(&mut self) {
        // Footer hover close closes the preview but does not block auto-open on future selection.
    }

    pub fn on_popup_hidden(&mut self) {
        self.active_item_id = None;
    }
}

/// The image body's right-click menu, as a text body has GTK's own: *Copy image*, and *Copy text*
/// for a recognised image (C-088).
fn image_menu(
    picture: &gtk4::Picture,
    current_item: &Rc<RefCell<Option<Summary>>>,
    on_copy_image: Rc<dyn Fn(i64)>,
    on_copy_text: Rc<dyn Fn(String)>,
) {
    let actions = gio::SimpleActionGroup::new();
    let copy_image = gio::SimpleAction::new("copy-image", None);
    {
        let current_item = current_item.clone();
        copy_image.connect_activate(move |_, _| {
            if let Some(item) = current_item.borrow().as_ref() {
                on_copy_image(item.id);
            }
        });
    }
    actions.add_action(&copy_image);
    let copy_text = gio::SimpleAction::new("copy-text", None);
    {
        let current_item = current_item.clone();
        copy_text.connect_activate(move |_, _| {
            if let Some(item) = current_item.borrow().as_ref() {
                on_copy_text(item.title.clone());
            }
        });
    }
    actions.add_action(&copy_text);
    picture.insert_action_group("image", Some(&actions));

    let model = gio::Menu::new();
    model.append(Some(&gettext("Copy image")), Some("image.copy-image"));
    let text_item = gio::MenuItem::new(Some(&gettext("Copy text")), Some("image.copy-text"));
    text_item.set_attribute_value("hidden-when", Some(&"action-disabled".to_variant()));
    model.append_item(&text_item);
    let menu = gtk4::PopoverMenu::from_model(Some(&model));
    menu.set_parent(picture);
    menu.set_has_arrow(false);
    menu.set_halign(gtk4::Align::Start);
    {
        let menu = menu.clone();
        picture.connect_destroy(move |_| menu.unparent());
    }

    let click = gtk4::GestureClick::builder()
        .button(gdk::BUTTON_SECONDARY)
        .build();
    {
        let current_item = current_item.clone();
        click.connect_pressed(move |gesture, _, x, y| {
            gesture.set_state(gtk4::EventSequenceState::Claimed);
            let ocr = current_item
                .borrow()
                .as_ref()
                .is_some_and(|item| item.ocr_text);
            copy_text.set_enabled(ocr);
            menu.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
            menu.popup();
        });
    }
    picture.add_controller(click);
}

/// The GTK4 Preview Pane Widget and controller.
#[derive(Clone)]
pub struct PreviewWidget {
    #[allow(dead_code)]
    container: gtk4::Box,
    revealer: gtk4::Revealer,
    frame: gtk4::ScrolledWindow,
    copy_text_button: gtk4::Button,
    pin_button: gtk4::ToggleButton,
    edit_button: gtk4::Button,
    #[allow(dead_code)]
    delete_button: gtk4::Button,
    #[allow(dead_code)]
    body_container: gtk4::Box,
    body_label: gtk4::Label,
    body_label_scroll: gtk4::ScrolledWindow,
    body_scroll: gtk4::ScrolledWindow,
    body_text_view: gtk4::TextView,
    body_picture: gtk4::Picture,
    #[allow(dead_code)]
    meta_grid: gtk4::Grid,
    app_icon: gtk4::Image,
    app_name_label: gtk4::Label,
    dim_label: gtk4::Label,
    dim_row: gtk4::Box,
    dim_value_label: gtk4::Label,
    size_label: gtk4::Label,
    size_row: gtk4::Box,
    size_value_label: gtk4::Label,
    swatch: gtk4::DrawingArea,
    show_swatch: Rc<std::cell::Cell<bool>>,
    /// The pin and delete keys as GTK labels ("Alt+P"), for the tooltips (TASK-2.3.4-R7).
    shortcut_labels: Rc<RefCell<(String, String)>>,
    first_copy_label: gtk4::Label,
    last_copy_label: gtk4::Label,
    copies_label: gtk4::Label,
    current_item: Rc<RefCell<Option<Summary>>>,
    /// One image decode in flight per popup: a decode cannot be cancelled, so a fast walk
    /// through image rows must not start one thread per row (TASK-2.3.4-R2).
    decode_slot: DecodeSlot,
    pub auto_open: Rc<RefCell<AutoOpenState>>,
    auto_open_source: Rc<RefCell<Option<glib::SourceId>>>,
}

impl PreviewWidget {
    pub fn new(
        on_pin_toggle: Rc<dyn Fn(i64, bool)>,
        on_delete: Rc<dyn Fn(i64)>,
        on_copy_text: Rc<dyn Fn(String)>,
        on_copy_image: Rc<dyn Fn(i64)>,
    ) -> Self {
        let revealer = gtk4::Revealer::builder()
            .transition_type(gtk4::RevealerTransitionType::SlideLeft)
            .transition_duration(250)
            .reveal_child(false)
            .build();

        let container = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(0)
            .vexpand(true)
            .css_classes(vec!["preview-pane".to_string()])
            .focusable(false)
            .build();

        // A pane is exactly its width: without this frame a `Picture` or wrapping label reports
        // its content's natural width and GTK grows the window to it (TASK-2.3.4-R6).
        // `Never` would take the child's natural size; `External` keeps `min_content_width` and
        // shows no scrollbar.
        let frame = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::External)
            .vscrollbar_policy(gtk4::PolicyType::External)
            .propagate_natural_width(false)
            .propagate_natural_height(false)
            .has_frame(false)
            .width_request(PREVIEW_DEFAULT_WIDTH)
            .min_content_width(PREVIEW_DEFAULT_WIDTH)
            .focusable(false)
            .child(&container)
            .build();
        revealer.set_child(Some(&frame));

        // Inset padding container (spacing.xl = 12)
        let inner_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(12)
            .margin_start(12)
            .margin_end(12)
            .margin_top(12)
            .margin_bottom(12)
            .vexpand(true)
            .focusable(false)
            .build();
        container.append(&inner_box);

        // Toolbar: icon buttons of sizes.preview-toolbar-button, gap 5 (spacing.sm)
        crate::preferences::ensure_dev_icons();
        let toolbar = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(5)
            .halign(gtk4::Align::Start)
            .focusable(false)
            .build();
        inner_box.append(&toolbar);

        // ■ SCR-02's toolbar: *Copy text* first, for an image whose text was recognised.
        let copy_text_button = gtk4::Button::builder()
            .icon_name("io.github.smlblr.Coppy-preview-copy-text-symbolic")
            .css_classes(vec![
                "header-icon-button".to_string(),
                "preview-toolbar-button".to_string(),
            ])
            .tooltip_text(shortcut_tooltip(
                &gettext("Press {key} to copy the extracted text."),
                "{key}",
                COPY_TEXT_KEY_LABEL,
            ))
            .width_request(TOOLBAR_BUTTON_SIZE)
            .height_request(TOOLBAR_BUTTON_SIZE)
            .focusable(true)
            .visible(false)
            .build();
        copy_text_button
            .update_property(&[gtk4::accessible::Property::Label(&gettext("Copy text"))]);
        toolbar.append(&copy_text_button);

        let pin_button = gtk4::ToggleButton::builder()
            .icon_name("io.github.smlblr.Coppy-preview-pin-symbolic")
            .css_classes(vec![
                "header-icon-button".to_string(),
                "preview-toolbar-button".to_string(),
            ])
            .tooltip_text(gettext("Pin"))
            .width_request(TOOLBAR_BUTTON_SIZE)
            .height_request(TOOLBAR_BUTTON_SIZE)
            .focusable(false)
            .build();
        toolbar.append(&pin_button);

        let edit_button = gtk4::Button::builder()
            .icon_name("io.github.smlblr.Coppy-preview-edit-symbolic")
            .css_classes(vec![
                "header-icon-button".to_string(),
                "preview-toolbar-button".to_string(),
            ])
            .tooltip_text(shortcut_tooltip(
                &gettext("Press {key} to edit the item."),
                "{key}",
                &accel_label(coppy_core::order::EDIT_ITEM_SHORTCUT),
            ))
            .action_name("win.edit-item")
            .width_request(TOOLBAR_BUTTON_SIZE)
            .height_request(TOOLBAR_BUTTON_SIZE)
            .focusable(false)
            .build();
        toolbar.append(&edit_button);

        let delete_button = gtk4::Button::builder()
            .icon_name("io.github.smlblr.Coppy-preview-delete-symbolic")
            .css_classes(vec![
                "header-icon-button".to_string(),
                "preview-toolbar-button".to_string(),
            ])
            .tooltip_text(shortcut_tooltip(
                &gettext("Press {deleteKey} to delete."),
                "{deleteKey}",
                &accel_label("<Alt>BackSpace"),
            ))
            .width_request(TOOLBAR_BUTTON_SIZE)
            .height_request(TOOLBAR_BUTTON_SIZE)
            .focusable(false)
            .build();
        toolbar.append(&delete_button);

        // Body area
        // The body takes the pane's free height, so the metadata stays put whatever is shown.
        let body_container = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .vexpand(true)
            .focusable(false)
            .build();
        inner_box.append(&body_container);

        let body_label = gtk4::Label::builder()
            .wrap(true)
            .wrap_mode(pango::WrapMode::WordChar)
            .xalign(0.0)
            .yalign(0.0)
            // A drag the body does not claim falls to the popup's background and moves it;
            // a selectable body claims it and selects instead.
            .selectable(true)
            .focusable(false)
            .css_classes(vec!["body".to_string(), "preview-body-text".to_string()])
            .visible(false)
            .build();
        // A hex colour's own colour above its text (user decision 2026-10-29); content, so it is
        // drawn, as the row's swatch is (DESIGN-RULES; DESIGN-TOKENS `sizes.preview-swatch`).
        let swatch = gtk4::DrawingArea::builder()
            .height_request(48)
            .hexpand(true)
            .margin_bottom(12)
            .css_classes(["preview-swatch"])
            .overflow(gtk4::Overflow::Hidden)
            .visible(false)
            .build();
        body_container.append(&swatch);
        // SCR-02 "Body (scrolls)": short text that is tall still takes only the free height, or it
        // pushes the metadata out and is cut at the pane's edge (TASK-2.3.4-R11).
        let body_label_scroll = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .child(&body_label)
            .focusable(false)
            .vexpand(true)
            .build();
        body_label
            .bind_property("visible", &body_label_scroll, "visible")
            .sync_create()
            .build();
        body_container.append(&body_label_scroll);

        let body_text_view = gtk4::TextView::builder()
            .editable(false)
            .cursor_visible(false)
            .focusable(false)
            .wrap_mode(gtk4::WrapMode::WordChar)
            .css_classes(vec!["body".to_string(), "preview-body-text".to_string()])
            .build();

        let body_scroll = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .child(&body_text_view)
            .focusable(false)
            .vexpand(true)
            .visible(false)
            .build();
        body_container.append(&body_scroll);

        let body_picture = gtk4::Picture::builder()
            .content_fit(gtk4::ContentFit::Contain)
            .can_shrink(true)
            .vexpand(true)
            .css_classes(vec!["preview-image".to_string()])
            .visible(false)
            .build();
        body_container.append(&body_picture);

        // Horizontal divider between body and metadata (1 px, 6 px margins)
        let div = gtk4::Separator::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .margin_top(6)
            .margin_bottom(6)
            .build();
        inner_box.append(&div);

        // Metadata grid: 2 columns, column gap 12, row gap 4
        let meta_grid = gtk4::Grid::builder()
            .column_spacing(12)
            .row_spacing(4)
            .focusable(false)
            .build();
        inner_box.append(&meta_grid);

        let mut row_idx = 0;

        // Row: Application
        let app_lbl = gtk4::Label::builder()
            .label(gettext("Application:"))
            .halign(gtk4::Align::End)
            .css_classes(vec!["preview-metadata-label".to_string()])
            .build();
        let app_val_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(4)
            .halign(gtk4::Align::Start)
            .build();
        let app_icon = gtk4::Image::builder()
            .icon_name("application-x-executable-symbolic")
            .pixel_size(11)
            .build();
        let app_name_label = gtk4::Label::builder()
            .halign(gtk4::Align::Start)
            .wrap(true)
            .css_classes(vec!["preview-metadata-value".to_string()])
            .build();
        app_val_box.append(&app_icon);
        app_val_box.append(&app_name_label);
        meta_grid.attach(&app_lbl, 0, row_idx, 1, 1);
        meta_grid.attach(&app_val_box, 1, row_idx, 1, 1);
        row_idx += 1;

        // Row: Dimensions (images only)
        let dim_label = gtk4::Label::builder()
            .label(gettext("Dimensions:"))
            .halign(gtk4::Align::End)
            .css_classes(vec!["preview-metadata-label".to_string()])
            .build();
        let dim_value_label = gtk4::Label::builder()
            .halign(gtk4::Align::Start)
            .css_classes(vec!["preview-metadata-value".to_string()])
            .build();
        let dim_row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .visible(false)
            .build();
        dim_row.append(&dim_value_label);
        meta_grid.attach(&dim_label, 0, row_idx, 1, 1);
        meta_grid.attach(&dim_row, 1, row_idx, 1, 1);
        row_idx += 1;

        // Row: Size (images only; Maccy 2.8.0, `0790189`)
        let size_label = gtk4::Label::builder()
            .label(pgettext("PreviewItemView/Size", "Size:"))
            .halign(gtk4::Align::End)
            .visible(false)
            .css_classes(vec!["preview-metadata-label".to_string()])
            .build();
        let size_value_label = gtk4::Label::builder()
            .halign(gtk4::Align::Start)
            .css_classes(vec!["preview-metadata-value".to_string()])
            .build();
        let size_row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .visible(false)
            .build();
        size_row.append(&size_value_label);
        meta_grid.attach(&size_label, 0, row_idx, 1, 1);
        meta_grid.attach(&size_row, 1, row_idx, 1, 1);
        row_idx += 1;

        // Row: First copy time
        let first_lbl = gtk4::Label::builder()
            .label(gettext("First copy time:"))
            .halign(gtk4::Align::End)
            .css_classes(vec!["preview-metadata-label".to_string()])
            .build();
        let first_copy_label = gtk4::Label::builder()
            .halign(gtk4::Align::Start)
            .wrap(true)
            .css_classes(vec!["preview-metadata-value".to_string()])
            .build();
        meta_grid.attach(&first_lbl, 0, row_idx, 1, 1);
        meta_grid.attach(&first_copy_label, 1, row_idx, 1, 1);
        row_idx += 1;

        // Row: Last copy time
        let last_lbl = gtk4::Label::builder()
            .label(gettext("Last copy time:"))
            .halign(gtk4::Align::End)
            .css_classes(vec!["preview-metadata-label".to_string()])
            .build();
        let last_copy_label = gtk4::Label::builder()
            .halign(gtk4::Align::Start)
            .wrap(true)
            .css_classes(vec!["preview-metadata-value".to_string()])
            .build();
        meta_grid.attach(&last_lbl, 0, row_idx, 1, 1);
        meta_grid.attach(&last_copy_label, 1, row_idx, 1, 1);
        row_idx += 1;

        // Row: Number of copies
        let copies_lbl = gtk4::Label::builder()
            .label(gettext("Number of copies:"))
            .halign(gtk4::Align::End)
            .css_classes(vec!["preview-metadata-label".to_string()])
            .build();
        let copies_label = gtk4::Label::builder()
            .halign(gtk4::Align::Start)
            .css_classes(vec!["preview-metadata-value".to_string()])
            .build();
        meta_grid.attach(&copies_lbl, 0, row_idx, 1, 1);
        meta_grid.attach(&copies_label, 1, row_idx, 1, 1);

        let current_item: Rc<RefCell<Option<Summary>>> = Rc::new(RefCell::new(None));
        let auto_open = Rc::new(RefCell::new(AutoOpenState::new(true)));
        let auto_open_source = Rc::new(RefCell::new(None));

        // Connect toolbar actions
        {
            let current_item = current_item.clone();
            let on_pin = on_pin_toggle.clone();
            // `clicked`, not `toggled`: `show_item`'s `set_active` must not pin or unpin the item.
            pin_button.connect_clicked(move |btn| {
                if let Some(item) = current_item.borrow().as_ref() {
                    let is_active = btn.is_active();
                    on_pin(item.id, is_active);
                }
            });
        }
        {
            let current_item = current_item.clone();
            let on_copy = on_copy_text.clone();
            copy_text_button.connect_clicked(move |_| {
                if let Some(item) = current_item.borrow().as_ref() {
                    on_copy(item.title.clone());
                }
            });
        }
        image_menu(&body_picture, &current_item, on_copy_image, on_copy_text);
        {
            let current_item = current_item.clone();
            let on_del = on_delete.clone();
            delete_button.connect_clicked(move |_| {
                if let Some(item) = current_item.borrow().as_ref() {
                    on_del(item.id);
                }
            });
        }

        Self {
            container,
            revealer,
            frame,
            copy_text_button,
            pin_button,
            edit_button,
            delete_button,
            body_container,
            body_label,
            body_label_scroll,
            body_scroll,
            body_text_view,
            body_picture,
            meta_grid,
            app_icon,
            app_name_label,
            dim_label,
            dim_row,
            dim_value_label,
            size_label,
            size_row,
            size_value_label,
            swatch,
            show_swatch: Rc::new(std::cell::Cell::new(true)),
            shortcut_labels: Rc::new(RefCell::new((
                accel_label("<Alt>p"),
                accel_label("<Alt>BackSpace"),
            ))),
            first_copy_label,
            last_copy_label,
            copies_label,
            current_item,
            decode_slot: DecodeSlot::default(),
            auto_open,
            auto_open_source,
        }
    }

    pub fn revealer(&self) -> &gtk4::Revealer {
        &self.revealer
    }

    /// The pin and delete keys follow their settings without reopening (TASK-2.3.4-R7).
    pub fn set_shortcuts(&self, pin_shortcut: &str, delete_shortcut: &str) {
        *self.shortcut_labels.borrow_mut() =
            (accel_label(pin_shortcut), accel_label(delete_shortcut));
        let (_, delete) = self.shortcut_labels.borrow().clone();
        self.delete_button.set_tooltip_text(Some(&shortcut_tooltip(
            &gettext("Press {deleteKey} to delete."),
            "{deleteKey}",
            &delete,
        )));
        self.update_pin_tooltip(self.pin_button.is_active());
    }

    pub fn set_show_swatch(&self, show: bool) {
        self.show_swatch.set(show);
    }

    fn update_pin_tooltip(&self, is_pinned: bool) {
        let (pin, _) = self.shortcut_labels.borrow().clone();
        let text = if is_pinned {
            gettext("Press {pinKey} to unpin.")
        } else {
            gettext("Press {pinKey} to pin.")
        };
        self.pin_button
            .set_tooltip_text(Some(&shortcut_tooltip(&text, "{pinKey}", &pin)));
    }

    /// The pane's width; nothing it shows can make it wider or narrower.
    pub fn set_width(&self, width: i32) {
        self.frame.set_width_request(width);
        self.frame.set_min_content_width(width);
    }

    #[allow(dead_code)]
    pub fn width(&self) -> i32 {
        self.frame.width_request()
    }

    #[allow(dead_code)]
    pub fn is_open(&self) -> bool {
        self.revealer.reveals_child()
    }

    pub fn set_transition_side(&self, side: PreviewSide) {
        match side {
            PreviewSide::Right => {
                self.revealer
                    .set_transition_type(gtk4::RevealerTransitionType::SlideRight);
            }
            PreviewSide::Left => {
                self.revealer
                    .set_transition_type(gtk4::RevealerTransitionType::SlideLeft);
            }
        }
    }

    pub fn reveal(&self, open: bool) {
        self.revealer.set_reveal_child(open);
    }

    /// Hides the pane without its slide, so its width is gone before the window shrinks.
    pub fn collapse_now(&self) {
        let duration = self.revealer.transition_duration();
        self.revealer.set_transition_duration(0);
        self.revealer.set_reveal_child(false);
        self.revealer.set_transition_duration(duration);
    }

    /// Updates the preview pane content from the given item snapshot.
    pub fn update_content(&self, item: Option<&Summary>, reader: Option<&StoreReaderHandle>) {
        *self.current_item.borrow_mut() = item.cloned();

        let Some(item) = item else {
            self.revealer.set_reveal_child(false);
            return;
        };

        // Pin toggle state
        let is_pinned = item.pin.is_some();
        self.pin_button.set_active(is_pinned);
        self.update_pin_tooltip(is_pinned);

        let body_kind = choose_body_kind(&item.kinds);

        let colour = (self.show_swatch.get() && body_kind == BodyKind::Text)
            .then(|| super::row::parse_hex_color(&item.title))
            .flatten();
        self.swatch.set_visible(colour.is_some());
        if let Some(rgba) = colour {
            self.swatch.set_draw_func(move |_, cr, w, h| {
                cr.set_source_rgba(
                    rgba.red().into(),
                    rgba.green().into(),
                    rgba.blue().into(),
                    rgba.alpha().into(),
                );
                cr.rectangle(0.0, 0.0, f64::from(w), f64::from(h));
                let _ = cr.fill();
            });
        }

        // Edit button is absent for images; *Copy text* shows only for a recognised image
        // (SCR-02's "Image | Copy text present", §15 item 12 hides it without OCR).
        self.edit_button.set_visible(body_kind != BodyKind::Image);
        self.copy_text_button
            .set_visible(body_kind == BodyKind::Image && item.ocr_text);

        // Populate metadata
        // The same .desktop lookup as the row: its name and icon, else the raw id and the
        // generic glyph (§5.9 Preview, §15 item 16).
        let app_id = item.application.clone().unwrap_or_default();
        if app_id.is_empty() {
            self.app_name_label.set_text("");
            self.app_icon
                .set_icon_name(Some("application-x-executable-symbolic"));
        } else {
            self.app_name_label
                .set_text(&super::list::app_display_name(&app_id));
            match super::list::app_gicon(&app_id) {
                Some(gicon) => self.app_icon.set_from_gicon(&gicon),
                None => self
                    .app_icon
                    .set_icon_name(Some("application-x-executable-symbolic")),
            }
        }

        // Dates formatting
        let date_pattern = gettext("%b %-d, %Y, %-I:%M %p");
        self.first_copy_label
            .set_text(&format_date_ms(item.first_copied_at, &date_pattern));
        self.last_copy_label
            .set_text(&format_date_ms(item.last_copied_at, &date_pattern));

        // Copy count formatting
        let grouping_sep = gettext(",");
        self.copies_label
            .set_text(&format_copies(item.number_of_copies as u64, &grouping_sep));

        let current_item_ref = self.current_item.clone();

        match body_kind {
            BodyKind::Image => {
                self.dim_label.set_visible(true);
                self.dim_row.set_visible(true);
                self.size_label.set_visible(true);
                self.size_row.set_visible(true);
                self.body_label.set_visible(false);
                self.body_scroll.set_visible(false);
                self.body_picture.set_visible(true);

                if let Some(reader) = reader {
                    let pic = self.body_picture.clone();
                    let label = self.body_label.clone();
                    let dim_val = self.dim_value_label.clone();
                    let size_val = self.size_value_label.clone();
                    let item_id = item.id;
                    let item_title = item.title.clone();
                    let reader = reader.clone();
                    let current_item_ref = current_item_ref.clone();
                    let decode_slot = self.decode_slot.clone();

                    glib::spawn_future_local(async move {
                        // Load without blob values first to determine image MIME type
                        let Ok(Some(stored)) = reader.load_item(item_id, false).await else {
                            return;
                        };
                        let image_mime = stored
                            .contents
                            .iter()
                            .find(|c| c.mime_type.starts_with("image/"))
                            .map(|c| c.mime_type.clone());

                        let Some(mime_type) = image_mime else {
                            return;
                        };

                        // The slot comes before the blob read, so queued requests hold no bytes.
                        let Some(_slot) = decode_slot.acquire().await else {
                            return;
                        };
                        if current_item_ref.borrow().as_ref().map(|s| s.id) != Some(item_id) {
                            return;
                        }
                        let Ok(bytes) = reader.read_content(item_id, &mime_type).await else {
                            return;
                        };

                        if current_item_ref.borrow().as_ref().map(|s| s.id) != Some(item_id) {
                            return;
                        }

                        dim_val.set_text("");
                        size_val.set_text(&glib::format_size(bytes.len() as u64));
                        let decision = decide_image_decode(&bytes);
                        let (width, height) = match decision {
                            ImageDecision::Decode { width, height } => (width, height),
                            ImageDecision::TooLarge { width, height } => {
                                dim_val.set_text(&format_dimensions(width, height));
                                pic.set_visible(false);
                                label.set_visible(true);
                                label.set_text(&item_title);
                                return;
                            }
                            ImageDecision::Refused => {
                                pic.set_visible(false);
                                label.set_visible(true);
                                label.set_text(&item_title);
                                return;
                            }
                        };
                        dim_val.set_text(&format_dimensions(width, height));

                        let res = off_thread(move || {
                            let input = decoder_input(bytes)?;
                            gdk::Texture::from_bytes(&glib::Bytes::from_owned(input)).ok()
                        })
                        .await
                        .flatten();
                        drop(_slot);

                        if current_item_ref.borrow().as_ref().map(|s| s.id) != Some(item_id) {
                            return;
                        }

                        if let Some(tex) = res {
                            pic.set_paintable(Some(&tex));
                            pic.set_visible(true);
                            label.set_visible(false);
                        } else {
                            pic.set_visible(false);
                            label.set_visible(true);
                            label.set_text(&item_title);
                        }
                    });
                }
            }
            BodyKind::FileList => {
                self.dim_label.set_visible(false);
                self.dim_row.set_visible(false);
                self.size_label.set_visible(false);
                self.size_row.set_visible(false);
                self.body_picture.set_visible(false);
                self.body_scroll.set_visible(false);
                self.body_label.set_visible(true);

                if let Some(reader) = reader {
                    let label = self.body_label.clone();
                    let item_id = item.id;
                    let reader = reader.clone();
                    let current_item_ref = current_item_ref.clone();

                    glib::spawn_future_local(async move {
                        let Ok(bytes) = reader.read_content(item_id, "text/uri-list").await else {
                            return;
                        };
                        if current_item_ref.borrow().as_ref().map(|s| s.id) != Some(item_id) {
                            return;
                        }
                        let Some(decoded) = off_thread(move || {
                            let text = String::from_utf8_lossy(&bytes).into_owned();
                            cut_text_preview(decode_uri_list(&text), MAX_TEXT_PREVIEW_CHARS)
                        })
                        .await
                        else {
                            return;
                        };
                        if current_item_ref.borrow().as_ref().map(|s| s.id) != Some(item_id) {
                            return;
                        }
                        label.set_text(&decoded);
                    });
                } else {
                    self.body_label.set_text(&item.title);
                }
            }
            BodyKind::Text => {
                self.dim_label.set_visible(false);
                self.dim_row.set_visible(false);
                self.size_label.set_visible(false);
                self.size_row.set_visible(false);
                self.body_picture.set_visible(false);

                let label = self.body_label.clone();
                let label_scroll = self.body_label_scroll.clone();
                let scroll = self.body_scroll.clone();
                let text_view = self.body_text_view.clone();
                let item_id = item.id;
                let item_title = item.title.clone();
                let kinds = item.kinds;
                let reader_opt = reader.cloned();
                let current_item_ref = current_item_ref.clone();

                glib::spawn_future_local(async move {
                    let mut text_opt = None;
                    if let Some(reader) = reader_opt {
                        if let Ok(Some(stored)) = reader.load_item(item_id, false).await {
                            let plain_mime = stored
                                .contents
                                .iter()
                                .find(|c| {
                                    c.mime_type == "text/plain;charset=utf-8"
                                        || c.mime_type == "text/plain"
                                })
                                .map(|c| c.mime_type.clone());

                            if kinds.text {
                                if let Some(mime) = plain_mime {
                                    if let Ok(bytes) = reader.read_content(item_id, &mime).await {
                                        text_opt = off_thread(move || {
                                            cut_text_preview(
                                                String::from_utf8_lossy(&bytes).into_owned(),
                                                MAX_TEXT_PREVIEW_CHARS,
                                            )
                                        })
                                        .await;
                                    }
                                }
                            } else if kinds.rich_text {
                                let rich_mime = stored
                                    .contents
                                    .iter()
                                    .find(|c| {
                                        c.mime_type == "text/html" || c.mime_type == "text/rtf"
                                    })
                                    .map(|c| c.mime_type.clone());

                                if let Some(mime) = rich_mime {
                                    if let Ok(bytes) = reader.read_content(item_id, &mime).await {
                                        let is_html = mime == "text/html";
                                        text_opt = off_thread(move || {
                                            let t = if is_html {
                                                richtext::html_to_text(&bytes)
                                            } else {
                                                richtext::rtf_to_text(&bytes)
                                            };
                                            cut_text_preview(t, MAX_TEXT_PREVIEW_CHARS)
                                        })
                                        .await;
                                    }
                                }
                            }
                        }
                    }

                    if current_item_ref.borrow().as_ref().map(|s| s.id) != Some(item_id) {
                        return;
                    }

                    let text =
                        cut_text_preview(text_opt.unwrap_or(item_title), MAX_TEXT_PREVIEW_CHARS);

                    let mode = decide_text_display_mode(text.len());
                    match mode {
                        TextDisplayMode::Label => {
                            label.set_text(&text);
                            label.set_visible(true);
                            scroll.set_visible(false);
                            label_scroll.vadjustment().set_value(0.0);
                        }
                        TextDisplayMode::TextView => {
                            let buffer = text_view.buffer();
                            buffer.set_text(&text);
                            buffer.place_cursor(&buffer.start_iter());
                            label.set_visible(false);
                            scroll.set_visible(true);
                            // Every item starts at its top; the adjustment's range only settles
                            // after the new text is laid out.
                            scroll.vadjustment().set_value(0.0);
                            let scroll = scroll.clone();
                            glib::idle_add_local_once(move || scroll.vadjustment().set_value(0.0));
                        }
                    }
                });
            }
        }
    }

    #[allow(dead_code)]
    pub fn auto_open_state(&self) -> &Rc<RefCell<AutoOpenState>> {
        &self.auto_open
    }

    pub fn cancel_auto_open(&self) {
        if let Some(src) = self.auto_open_source.borrow_mut().take() {
            src.remove();
        }
    }

    pub fn schedule_auto_open(&self, delay_ms: u32, on_trigger: Rc<dyn Fn()>) {
        self.cancel_auto_open();
        let trigger = on_trigger.clone();
        let auto_source = self.auto_open_source.clone();
        let source_id =
            glib::timeout_add_local_once(Duration::from_millis(delay_ms as u64), move || {
                *auto_source.borrow_mut() = None;
                trigger();
            });
        *self.auto_open_source.borrow_mut() = Some(source_id);
    }

    #[doc(hidden)]
    #[allow(dead_code)]
    pub fn body_label(&self) -> &gtk4::Label {
        &self.body_label
    }

    #[allow(dead_code)] // display tests
    pub fn body_label_scroll(&self) -> &gtk4::ScrolledWindow {
        &self.body_label_scroll
    }

    #[doc(hidden)]
    #[allow(dead_code)]
    pub fn body_picture(&self) -> &gtk4::Picture {
        &self.body_picture
    }

    #[cfg(test)]
    pub fn app_for_test(&self) -> (String, Option<String>) {
        (
            self.app_name_label.text().to_string(),
            self.app_icon.icon_name().map(|n| n.to_string()),
        )
    }

    #[cfg(test)]
    pub fn pin_button_active_for_test(&self) -> bool {
        self.pin_button.is_active()
    }

    #[doc(hidden)]
    #[allow(dead_code)]
    /// The grid's *Dimensions* label: hidden with the value for anything but an image
    /// (TASK-2.3.4-R5).
    pub fn dim_label(&self) -> &gtk4::Label {
        &self.dim_label
    }

    #[allow(dead_code)]
    pub fn dim_value_label(&self) -> &gtk4::Label {
        &self.dim_value_label
    }

    #[doc(hidden)]
    #[allow(dead_code)]
    pub fn toolbar_buttons(&self) -> [gtk4::Widget; 4] {
        [
            self.copy_text_button.clone().upcast(),
            self.pin_button.clone().upcast(),
            self.edit_button.clone().upcast(),
            self.delete_button.clone().upcast(),
        ]
    }

    #[doc(hidden)]
    #[allow(dead_code)]
    pub fn size_label(&self) -> &gtk4::Label {
        &self.size_label
    }

    #[doc(hidden)]
    #[allow(dead_code)]
    pub fn size_value_label(&self) -> &gtk4::Label {
        &self.size_value_label
    }

    #[doc(hidden)]
    #[allow(dead_code)]
    pub fn swatch(&self) -> &gtk4::DrawingArea {
        &self.swatch
    }

    #[doc(hidden)]
    #[allow(dead_code)]
    pub fn frame(&self) -> &gtk4::ScrolledWindow {
        &self.frame
    }

    #[doc(hidden)]
    #[allow(dead_code)]
    pub fn meta_grid(&self) -> &gtk4::Grid {
        &self.meta_grid
    }

    #[doc(hidden)]
    #[allow(dead_code)]
    pub fn body_scroll(&self) -> &gtk4::ScrolledWindow {
        &self.body_scroll
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn the_drag_clamp_keeps_the_pane_between_the_minimum_and_the_work_area() {
        let bound = preview_width_bound(Some(1366), 450, 11);
        assert_eq!(bound, 905);
        assert_eq!(clamp_preview_width(120, bound), 200);
        assert_eq!(clamp_preview_width(2000, bound), 905);
        assert_eq!(clamp_preview_width(640, bound), 640);
        // A work area narrower than list + minimum pane still leaves the minimum.
        assert_eq!(preview_width_bound(Some(600), 450, 11), 200);
        assert_eq!(preview_width_bound(None, 450, 11), 800);
    }

    #[test]
    fn the_delta_accumulator_sums_motions_and_resets_when_taken() {
        let acc = DeltaAccumulator::default();
        acc.add(30);
        acc.add(-10);
        acc.add(40);
        assert_eq!(acc.take(), 60);
        assert_eq!(acc.take(), 0);
    }

    #[test]
    fn choose_body_kind_prefers_image_over_file_over_text() {
        assert_eq!(
            choose_body_kind_from_types(&["text/plain", "image/png", "text/uri-list"]),
            BodyKind::Image
        );
        assert_eq!(
            choose_body_kind_from_types(&["text/plain", "text/uri-list"]),
            BodyKind::FileList
        );
        assert_eq!(
            choose_body_kind_from_types(&["text/plain", "text/html"]),
            BodyKind::Text
        );

        let kinds_image = ContentKinds {
            text: true,
            rich_text: true,
            image: true,
            files: true,
        };
        assert_eq!(choose_body_kind(&kinds_image), BodyKind::Image);

        let kinds_file = ContentKinds {
            text: true,
            rich_text: true,
            image: false,
            files: true,
        };
        assert_eq!(choose_body_kind(&kinds_file), BodyKind::FileList);

        let kinds_text = ContentKinds {
            text: true,
            rich_text: true,
            image: false,
            files: false,
        };
        assert_eq!(choose_body_kind(&kinds_text), BodyKind::Text);
    }

    #[test]
    fn choose_text_mime_type_prefers_plain_over_html_over_rtf() {
        assert_eq!(
            choose_text_mime_type(&["text/rtf", "text/html", "text/plain;charset=utf-8"]),
            Some("text/plain")
        );
        assert_eq!(
            choose_text_mime_type(&["text/rtf", "text/html"]),
            Some("text/html")
        );
        assert_eq!(choose_text_mime_type(&["text/rtf"]), Some("text/rtf"));
        assert_eq!(choose_text_mime_type(&["image/png"]), None);
    }

    #[test]
    fn format_date_time_matches_fixed_timestamp_criterion() {
        let dt = glib::DateTime::from_utc(2026, 10, 18, 9, 14, 0.0).expect("valid date");
        let formatted = format_date_time(&dt, "%b %-d, %Y, %-I:%M %p");
        assert_eq!(formatted, "Oct 18, 2026, 9:14 AM");
    }

    #[test]
    fn decide_text_display_mode_threshold_is_1000_bytes() {
        assert_eq!(decide_text_display_mode(999), TextDisplayMode::Label);
        assert_eq!(decide_text_display_mode(1000), TextDisplayMode::TextView);
        assert_eq!(decide_text_display_mode(10_000), TextDisplayMode::TextView);
    }

    #[test]
    fn decode_uri_list_parses_paths_and_ignores_comments() {
        let raw = "# Comment\r\nfile:///home/a%20b/c.txt\r\nfile:///etc/hosts\r\nhttps://example.com/foo%20bar\r\n";
        let decoded = decode_uri_list(raw);
        assert_eq!(
            decoded,
            "/home/a b/c.txt\n/etc/hosts\nhttps://example.com/foo%20bar"
        );
    }

    #[test]
    fn format_dimensions_uses_multiplication_sign() {
        assert_eq!(format_dimensions(1920, 1080), "1920×1080");
        assert_eq!(format_dimensions(376, 212), "376×212");
    }

    #[test]
    fn format_copies_groups_from_10000_only() {
        assert_eq!(format_copies(9999, ","), "9999");
        assert_eq!(format_copies(10000, ","), "10,000");
        assert_eq!(format_copies(12345, ","), "12,345");
        assert_eq!(format_copies(12345, "."), "12.345");
    }

    #[test]
    fn decide_side_maps_outcomes_correctly() {
        assert_eq!(
            decide_side(Some(SlideOutcome::Right)),
            (PreviewSide::Right, false)
        );
        assert_eq!(
            decide_side(Some(SlideOutcome::Left)),
            (PreviewSide::Left, false)
        );
        assert_eq!(
            decide_side(Some(SlideOutcome::NoWindow)),
            (PreviewSide::Right, true)
        );
        assert_eq!(
            decide_side(Some(SlideOutcome::Failed)),
            (PreviewSide::Right, true)
        );
        assert_eq!(decide_side(None), (PreviewSide::Right, true));
    }

    /// The same arithmetic as `placement.js` `computePopupPosition` and `computeSlide`.
    #[test]
    fn predicted_preview_side_follows_the_extensions_placement() {
        use coppy_desktop::popup::{PopupPosition, PresentRequest};
        let request = |position, anchor, screen, rel| PresentRequest {
            position,
            anchor,
            screen,
            rel,
        };
        let one = [(0, 0, 1920, 1080)];
        let two = [(0, 0, 1920, 1080), (1920, 0, 2560, 1440)];
        let panel = |x| request(PopupPosition::PanelIcon, (x, 0), 0, (0.5, 0.8));
        let side = |r, pointer, monitors: &[MonitorRect]| {
            predicted_preview_side(&r, pointer, 460, 411, monitors, &[])
        };
        // Panel icon: the left edge at the button, kept on the monitor.
        assert_eq!(side(panel(400), None, &one), Some(PreviewSide::Right));
        assert_eq!(side(panel(1049), None, &one), Some(PreviewSide::Right));
        assert_eq!(side(panel(1050), None, &one), Some(PreviewSide::Left));
        assert_eq!(side(panel(1800), None, &one), Some(PreviewSide::Left));
        assert_eq!(side(panel(2000), None, &two), Some(PreviewSide::Right));
        // Cursor: 16 px from the pointer; unknown without it.
        let cursor = request(PopupPosition::Cursor, (0, 0), 0, (0.5, 0.8));
        assert_eq!(
            side(cursor.clone(), Some((1033, 300)), &one),
            Some(PreviewSide::Right)
        );
        assert_eq!(
            side(cursor.clone(), Some((1034, 300)), &one),
            Some(PreviewSide::Left)
        );
        assert_eq!(
            side(cursor.clone(), Some((1808, 135)), &one),
            Some(PreviewSide::Left)
        );
        assert_eq!(side(cursor, None, &one), None);
        // Centre and last position.
        let centre = request(PopupPosition::Center, (0, 0), 0, (0.5, 0.8));
        assert_eq!(
            side(centre, Some((100, 100)), &one),
            Some(PreviewSide::Right)
        );
        let last = |rel_x| request(PopupPosition::LastPosition, (0, 0), 1, (rel_x, 0.3));
        assert_eq!(side(last(0.25), None, &one), Some(PreviewSide::Right));
        assert_eq!(side(last(0.95), None, &one), Some(PreviewSide::Left));
        // The paste target's window is not the app's to know.
        let window = request(PopupPosition::Window, (0, 0), 0, (0.5, 0.8));
        assert_eq!(side(window, Some((100, 100)), &one), None);
        // A 64 px dock on the right: the work area, not the monitor, decides (TASK-5.1.1).
        let docked = [(0, 32, 1856, 1048)];
        let with_dock = |r| predicted_preview_side(&r, None, 460, 411, &one, &docked);
        assert_eq!(with_dock(panel(1000)), Some(PreviewSide::Left));
        assert_eq!(with_dock(panel(985)), Some(PreviewSide::Right));
        assert_eq!(side(panel(1000), None, &one), Some(PreviewSide::Right));
        // A work area of another monitor never applies.
        let elsewhere = [(1920, 0, 2496, 1440)];
        assert_eq!(
            predicted_preview_side(&panel(1000), None, 460, 411, &one, &elsewhere),
            Some(PreviewSide::Right)
        );
    }

    #[test]
    fn auto_open_state_transitions() {
        let mut st = AutoOpenState::new(true);
        // Initially shown with item 42 -> timer should schedule
        assert!(st.on_popup_shown(Some(42)));
        assert_eq!(st.active_item_id, Some(42));
        assert!(!st.hand_closed);

        // Hand close blocks further auto-open
        st.on_hand_close();
        assert!(st.hand_closed);
        assert!(!st.on_selection_changed(Some(43), false));

        // Footer hover close closes but doesn't block future auto-open
        st.hand_closed = false;
        st.on_footer_hover_close();
        assert!(!st.hand_closed);
        assert!(st.on_selection_changed(Some(44), false));

        // Selection move while closed and not hand closed schedules timer
        assert!(st.on_selection_changed(Some(45), false));

        // Selection move while open does not schedule auto-open timer
        assert!(!st.on_selection_changed(Some(46), true));

        // Popup hidden clears active item
        st.on_popup_hidden();
        assert_eq!(st.active_item_id, None);

        // Reopening popup resets hand_closed
        st.on_hand_close();
        assert!(st.hand_closed);
        assert!(st.on_popup_shown(Some(47)));
        assert!(!st.hand_closed);
    }

    #[test]
    fn test_read_jpeg_dimensions() {
        let mut jpeg = vec![
            0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x11, 0x08, 0x02, 0x00, 0x03, 0x00, 0x03,
        ];
        jpeg.extend_from_slice(&[0x01, 0x11, 0x00, 0x02, 0x11, 0x01, 0x03, 0x11, 0x01]);
        assert_eq!(read_jpeg_dimensions(&jpeg), Some((768, 512)));

        assert_eq!(read_jpeg_dimensions(b"not a jpeg file"), None);
        assert_eq!(read_jpeg_dimensions(&[0xFF, 0xD8, 0xFF]), None);
    }

    fn png_header(width: u32, height: u32) -> Vec<u8> {
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        png.extend_from_slice(&width.to_be_bytes());
        png.extend_from_slice(&height.to_be_bytes());
        png.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
        // An IDAT chunk follows, so the bytes are a decodable-looking image.
        png.extend_from_slice(b"\0\0\0\x0aIDAT\x78\x9c\x63\0\x01\0\0\x05\0\x01\0\0\0\0");
        png
    }

    fn jpeg_with_fill(width: u16, height: u16) -> Vec<u8> {
        let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xFF, 0xFF, 0xC0, 0x00, 0x11, 0x08];
        jpeg.extend_from_slice(&height.to_be_bytes());
        jpeg.extend_from_slice(&width.to_be_bytes());
        jpeg.extend_from_slice(&[0x03, 0x01, 0x22, 0x00, 0x02, 0x11, 0x01, 0x03, 0x11, 0x01]);
        jpeg
    }

    #[test]
    fn cut_text_preview_never_splits_a_character() {
        let mut text = "a".repeat(MAX_TEXT_PREVIEW_CHARS - 1);
        text.push('ğ');
        text.push_str(&"ü".repeat(10));
        let cut = cut_text_preview(text, MAX_TEXT_PREVIEW_CHARS);
        assert!(cut.ends_with("\n…"));
        assert_eq!(cut.len(), MAX_TEXT_PREVIEW_CHARS - 1 + "\n…".len());

        let emoji = "😀".repeat(20_000);
        let cut = cut_text_preview(emoji, MAX_TEXT_PREVIEW_CHARS);
        assert!(cut.trim_end_matches("\n…").chars().all(|c| c == '😀'));

        assert_eq!(cut_text_preview("short".to_string(), 10), "short");
    }

    fn png_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut chunk = u32::try_from(data.len()).unwrap().to_be_bytes().to_vec();
        chunk.extend_from_slice(kind);
        chunk.extend_from_slice(data);
        let mut crc = u32::MAX;
        for &byte in &chunk[4..] {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
            }
        }
        chunk.extend_from_slice(&(!crc).to_be_bytes());
        chunk
    }

    fn deflate(data: &[u8]) -> Vec<u8> {
        use gtk4::gio;
        use gtk4::gio::prelude::*;
        let out = gio::MemoryOutputStream::new_resizable();
        let zlib = gio::ZlibCompressor::new(gio::ZlibCompressorFormat::Zlib, 9);
        let stream = gio::ConverterOutputStream::new(&out, &zlib);
        let none = None::<&gio::Cancellable>;
        stream.write_all(data, none).unwrap();
        stream.close(none).unwrap();
        out.steal_as_bytes().to_vec()
    }

    /// C-095: 16×16 PNGs that unpack to far more than their size says, through the real decoder.
    /// 150 text chunks are about 1 MB and took over 1 GB; a profile and pixel data are kept.
    #[test]
    fn a_small_png_cannot_make_the_decoder_use_gigabytes() {
        let header = [0, 0, 0, 16, 0, 0, 0, 16, 8, 0, 0, 0, 0];
        let pixels = deflate(&[0; 16 * 17]);
        let mut text = b"Comment\0\0".to_vec();
        text.extend(deflate(&vec![b'a'; 7_500_000]));
        let mut profile = b"icc\0\0".to_vec();
        profile.extend(deflate(&vec![0; 60_000_000]));
        assert!(profile.len() <= 64 * 1024, "the filter keeps this profile");
        let flood = deflate(&vec![0; 300_000_000]);

        let end: (&[u8; 4], &[u8]) = (b"IEND", b"");
        let mut texts: Vec<(&[u8; 4], &[u8])> = vec![(b"IHDR", &header)];
        texts.extend(std::iter::repeat_n((b"zTXt", text.as_slice()), 150));
        texts.extend([(b"IDAT", pixels.as_slice()), end]);
        decode_within_200_mb("text chunks", png_of(&texts));
        decode_within_200_mb(
            "colour profile",
            png_of(&[
                (b"IHDR", &header),
                (b"iCCP", &profile),
                (b"IDAT", &pixels),
                end,
            ]),
        );
        decode_within_200_mb(
            "pixel data",
            png_of(&[(b"IHDR", &header), (b"IDAT", &flood), end]),
        );
    }

    fn decode_within_200_mb(what: &str, bomb: Vec<u8>) {
        assert!(matches!(
            decide_image_decode(&bomb),
            ImageDecision::Decode { .. }
        ));

        let peak = || -> u64 {
            let status = std::fs::read_to_string("/proc/self/status").unwrap();
            let line = status.lines().find(|l| l.starts_with("VmHWM:")).unwrap();
            line.split_whitespace().nth(1).unwrap().parse().unwrap()
        };
        // 5 resets this process's peak (proc_pid_clear_refs(5)).
        std::fs::write("/proc/self/clear_refs", "5").unwrap();
        let before = peak();
        let input = decoder_input(bomb).expect("the chunks add up");
        // Refusing the image is fine; what it may not do is take the memory.
        let texture = gdk::Texture::from_bytes(&glib::Bytes::from_owned(input));
        let grown = (peak() - before) / 1024;
        println!("{what}: {grown} MB, decoded: {}", texture.is_ok());
        assert!(grown < 200, "{what}: decoding took {grown} MB");
    }

    fn png_of(chunks: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        for (kind, data) in chunks {
            png.extend(png_chunk(kind, data));
        }
        png
    }

    /// C-095: what does not draw the image never reaches the decoder; what does is untouched.
    #[test]
    fn decoder_input_drops_the_chunks_that_expand() {
        let header = [0, 0, 0, 16, 0, 0, 0, 16, 8, 3, 0, 0, 0];
        let clean: &[(&[u8; 4], &[u8])] = &[
            (b"IHDR", &header),
            (b"gAMA", &[0, 0, 177, 143]),
            (b"iCCP", b"profile"),
            (b"PLTE", &[1, 2, 3]),
            (b"tRNS", &[0]),
            (b"IDAT", b"first"),
            (b"IDAT", b"second"),
            (b"IEND", b""),
        ];
        let clean_png = png_of(clean);
        assert_eq!(decoder_input(clean_png.clone()), Some(clean_png.clone()));

        let big = vec![0; 70_000];
        let mut hostile = clean.to_vec();
        for _ in 0..200 {
            hostile.insert(3, (b"zTXt", b"bomb"));
            hostile.insert(3, (b"iTXt", b"bomb"));
            hostile.insert(3, (b"iCCP", b"another profile"));
        }
        hostile.insert(1, (b"eXIf", &big));
        hostile.insert(1, (b"fdAT", b"frame"));
        hostile.push((b"zTXt", b"after the end"));
        assert_eq!(decoder_input(png_of(&hostile)), Some(clean_png.clone()));

        // A length past the end, and a file that stops before IEND.
        assert_eq!(decoder_input(png_header(16, 16)), None);
        let mut long = clean_png;
        long[33..37].copy_from_slice(&u32::MAX.to_be_bytes());
        assert_eq!(decoder_input(long), None);

        let jpeg = jpeg_with_fill(640, 480);
        assert_eq!(decoder_input(jpeg.clone()), Some(jpeg));
    }

    #[test]
    fn image_decision_fails_closed() {
        assert_eq!(
            decide_image_decode(&png_header(30_000, 30_000)),
            ImageDecision::TooLarge {
                width: 30_000,
                height: 30_000
            }
        );
        assert_eq!(
            decide_image_decode(&png_header(1920, 1080)),
            ImageDecision::Decode {
                width: 1920,
                height: 1080
            }
        );
        assert_eq!(
            decide_image_decode(&jpeg_with_fill(65_535, 65_535)),
            ImageDecision::TooLarge {
                width: 65_535,
                height: 65_535
            }
        );
        assert_eq!(
            read_jpeg_dimensions(&jpeg_with_fill(640, 480)),
            Some((640, 480))
        );
        // A TEM marker (no length) right before a large SOF must not hide it behind a small one.
        let mut tem = vec![0xFF, 0xD8, 0xFF, 0x01];
        tem.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x11, 0x08, 0x4E, 0x20, 0x4E, 0x20]);
        tem.extend_from_slice(&[0u8; 12]);
        tem.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x11, 0x08, 0x00, 0x10, 0x00, 0x10]);
        tem.extend_from_slice(&[0u8; 12]);
        assert_eq!(
            decide_image_decode(&tem),
            ImageDecision::TooLarge {
                width: 20_000,
                height: 20_000
            }
        );
        // Bytes outside any segment before the frame header: lost sync, refused.
        assert_eq!(
            read_jpeg_dimensions(&[0xFF, 0xD8, 0x12, 0x34, 0xFF, 0xC0]),
            None
        );
        assert_eq!(
            decide_image_decode(b"GIF89a\x10\x00\x10\x00"),
            ImageDecision::Refused
        );
        assert_eq!(
            decide_image_decode(b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>"),
            ImageDecision::Refused
        );
        assert_eq!(decide_image_decode(b"II*\0tiff"), ImageDecision::Refused);
        assert_eq!(
            decide_image_decode(&png_header(0, 10)),
            ImageDecision::Refused
        );
    }

    #[test]
    fn test_exceeds_pixel_cap() {
        assert!(!exceeds_pixel_cap(1920, 1080));
        assert!(!exceeds_pixel_cap(4096, 4096));
        assert!(exceeds_pixel_cap(4097, 100));
        assert!(exceeds_pixel_cap(100, 4097));
        assert!(exceeds_pixel_cap(30000, 30000));
        assert!(exceeds_pixel_cap(5000, 5000));
    }
}
