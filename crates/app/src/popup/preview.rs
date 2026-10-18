//! SCR-02 Preview pane: toolbar, body kinds, metadata grid and auto-open state (TASK-2.3.4).

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gettextrs::gettext;
use gtk4::gdk;
use gtk4::glib;
use gtk4::pango;
use gtk4::prelude::*;
use linuxxy_core::richtext;
use linuxxy_core::store::{ContentKinds, Summary};
use linuxxy_desktop::popup::SlideOutcome;
use linuxxy_desktop::store_worker::StoreReaderHandle;

/// Default width of the preview pane in logical pixels.
pub const PREVIEW_DEFAULT_WIDTH: i32 = 400;
/// Minimum width of the preview pane in logical pixels.
#[allow(dead_code)]
pub const PREVIEW_MIN_WIDTH: i32 = 200;
/// Extra width added to the popup window: pane width (400) + divider (1) + 2 * spacing.sm (10) = 411.
pub const PREVIEW_SLIDE_EXTRA_WIDTH: i32 = 411;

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
            if idx > 0 && (len - idx) % 3 == 0 {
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

/// Extract PNG dimensions from the IHDR chunk if present.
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

/// The GTK4 Preview Pane Widget and controller.
#[derive(Clone)]
pub struct PreviewWidget {
    #[allow(dead_code)]
    container: gtk4::Box,
    revealer: gtk4::Revealer,
    pin_button: gtk4::ToggleButton,
    edit_button: gtk4::Button,
    #[allow(dead_code)]
    delete_button: gtk4::Button,
    #[allow(dead_code)]
    body_container: gtk4::Box,
    body_label: gtk4::Label,
    body_scroll: gtk4::ScrolledWindow,
    body_text_view: gtk4::TextView,
    body_picture: gtk4::Picture,
    #[allow(dead_code)]
    meta_grid: gtk4::Grid,
    app_icon: gtk4::Image,
    app_name_label: gtk4::Label,
    dim_row: gtk4::Box,
    dim_value_label: gtk4::Label,
    first_copy_label: gtk4::Label,
    last_copy_label: gtk4::Label,
    copies_label: gtk4::Label,
    current_item: Rc<RefCell<Option<Summary>>>,
    pub auto_open: Rc<RefCell<AutoOpenState>>,
    auto_open_source: Rc<RefCell<Option<glib::SourceId>>>,
}

impl PreviewWidget {
    pub fn new(on_pin_toggle: Rc<dyn Fn(i64, bool)>, on_delete: Rc<dyn Fn(i64)>) -> Self {
        let revealer = gtk4::Revealer::builder()
            .transition_type(gtk4::RevealerTransitionType::SlideLeft)
            .transition_duration(250)
            .reveal_child(false)
            .build();

        let container = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(0)
            .width_request(PREVIEW_DEFAULT_WIDTH)
            .css_classes(vec!["preview-pane".to_string()])
            .focusable(false)
            .build();

        revealer.set_child(Some(&container));

        // Inset padding container (spacing.xl = 12)
        let inner_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(12)
            .margin_start(12)
            .margin_end(12)
            .margin_top(12)
            .margin_bottom(12)
            .focusable(false)
            .build();
        container.append(&inner_box);

        // Toolbar: 24x24 icon buttons, gap 5 (spacing.sm)
        let toolbar = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(5)
            .halign(gtk4::Align::Start)
            .focusable(false)
            .build();
        inner_box.append(&toolbar);

        let pin_button = gtk4::ToggleButton::builder()
            .icon_name("view-pin-symbolic")
            .css_classes(vec!["header-icon-button".to_string()])
            .tooltip_text(gettext("Pin"))
            .width_request(24)
            .height_request(24)
            .focusable(false)
            .build();
        toolbar.append(&pin_button);

        let edit_button = gtk4::Button::builder()
            .icon_name("document-edit-symbolic")
            .css_classes(vec!["header-icon-button".to_string()])
            .tooltip_text(gettext("Edit"))
            .action_name("win.edit-item")
            .width_request(24)
            .height_request(24)
            .focusable(false)
            .build();
        toolbar.append(&edit_button);

        let delete_button = gtk4::Button::builder()
            .icon_name("user-trash-symbolic")
            .css_classes(vec!["header-icon-button".to_string()])
            .tooltip_text(gettext("Delete"))
            .width_request(24)
            .height_request(24)
            .focusable(false)
            .build();
        toolbar.append(&delete_button);

        // Body area
        let body_container = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .vexpand(false)
            .focusable(false)
            .build();
        inner_box.append(&body_container);

        let body_label = gtk4::Label::builder()
            .wrap(true)
            .wrap_mode(pango::WrapMode::WordChar)
            .xalign(0.0)
            .yalign(0.0)
            .selectable(false)
            .focusable(false)
            .css_classes(vec!["body".to_string(), "preview-body-text".to_string()])
            .visible(false)
            .build();
        body_container.append(&body_label);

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
            .height_request(150)
            .visible(false)
            .build();
        body_container.append(&body_scroll);

        let body_picture = gtk4::Picture::builder()
            .content_fit(gtk4::ContentFit::Contain)
            .can_shrink(true)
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
        let dim_lbl = gtk4::Label::builder()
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
        meta_grid.attach(&dim_lbl, 0, row_idx, 1, 1);
        meta_grid.attach(&dim_row, 1, row_idx, 1, 1);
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
            pin_button.connect_toggled(move |btn| {
                if let Some(item) = current_item.borrow().as_ref() {
                    let is_active = btn.is_active();
                    on_pin(item.id, is_active);
                }
            });
        }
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
            pin_button,
            edit_button,
            delete_button,
            body_container,
            body_label,
            body_scroll,
            body_text_view,
            body_picture,
            meta_grid,
            app_icon,
            app_name_label,
            dim_row,
            dim_value_label,
            first_copy_label,
            last_copy_label,
            copies_label,
            current_item,
            auto_open,
            auto_open_source,
        }
    }

    pub fn revealer(&self) -> &gtk4::Revealer {
        &self.revealer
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
        self.pin_button.set_tooltip_text(Some(&if is_pinned {
            gettext("Unpin")
        } else {
            gettext("Pin")
        }));

        let body_kind = choose_body_kind(&item.kinds);

        // Edit button is absent for images
        self.edit_button.set_visible(body_kind != BodyKind::Image);

        // Populate metadata
        let app_name = item.application.clone().unwrap_or_default();
        if app_name.is_empty() {
            self.app_name_label.set_text("");
            self.app_icon
                .set_icon_name(Some("application-x-executable-symbolic"));
        } else {
            self.app_name_label.set_text(&app_name);
            if let Some(display) = gdk::Display::default() {
                let icon_theme = gtk4::IconTheme::for_display(&display);
                if icon_theme.has_icon(&app_name) {
                    self.app_icon.set_icon_name(Some(&app_name));
                } else {
                    self.app_icon
                        .set_icon_name(Some("application-x-executable-symbolic"));
                }
            } else {
                self.app_icon
                    .set_icon_name(Some("application-x-executable-symbolic"));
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

        match body_kind {
            BodyKind::Image => {
                self.dim_row.set_visible(true);
                self.body_label.set_visible(false);
                self.body_scroll.set_visible(false);
                self.body_picture.set_visible(true);

                if let Some(reader) = reader {
                    let pic = self.body_picture.clone();
                    let dim_val = self.dim_value_label.clone();
                    let item_id = item.id;
                    let reader = reader.clone();
                    glib::spawn_future_local(async move {
                        if let Ok(Some(stored)) = reader.load_item(item_id, true).await {
                            let png_bytes = stored
                                .contents
                                .iter()
                                .find(|c| c.mime_type == "image/png")
                                .and_then(|c| c.value.as_deref());
                            let jpeg_bytes = stored
                                .contents
                                .iter()
                                .find(|c| c.mime_type == "image/jpeg")
                                .and_then(|c| c.value.as_deref());

                            if let Some(bytes) = png_bytes {
                                if let Some((w, h)) = read_png_dimensions(bytes) {
                                    dim_val.set_text(&format_dimensions(w, h));
                                }
                                let glib_bytes = glib::Bytes::from(bytes);
                                if let Ok(tex) = gdk::Texture::from_bytes(&glib_bytes) {
                                    pic.set_paintable(Some(&tex));
                                }
                            } else if let Some(bytes) = jpeg_bytes {
                                let glib_bytes = glib::Bytes::from(bytes);
                                if let Ok(tex) = gdk::Texture::from_bytes(&glib_bytes) {
                                    dim_val.set_text(&format_dimensions(
                                        tex.width() as u32,
                                        tex.height() as u32,
                                    ));
                                    pic.set_paintable(Some(&tex));
                                }
                            }
                        }
                    });
                }
            }
            BodyKind::FileList => {
                self.dim_row.set_visible(false);
                self.body_picture.set_visible(false);
                self.body_scroll.set_visible(false);
                self.body_label.set_visible(true);

                if let Some(reader) = reader {
                    let label = self.body_label.clone();
                    let item_id = item.id;
                    let reader = reader.clone();
                    glib::spawn_future_local(async move {
                        if let Ok(Some(stored)) = reader.load_item(item_id, true).await {
                            if let Some(bytes) = stored
                                .contents
                                .iter()
                                .find(|c| c.mime_type == "text/uri-list")
                                .and_then(|c| c.value.as_deref())
                            {
                                let text = String::from_utf8_lossy(bytes);
                                let decoded = decode_uri_list(&text);
                                label.set_text(&decoded);
                            }
                        }
                    });
                } else {
                    self.body_label.set_text(&item.title);
                }
            }
            BodyKind::Text => {
                self.dim_row.set_visible(false);
                self.body_picture.set_visible(false);

                let label = self.body_label.clone();
                let scroll = self.body_scroll.clone();
                let text_view = self.body_text_view.clone();
                let item_id = item.id;
                let item_title = item.title.clone();
                let kinds = item.kinds;
                let reader_opt = reader.cloned();

                glib::spawn_future_local(async move {
                    let mut text_opt = None;
                    if let Some(reader) = reader_opt {
                        if let Ok(Some(stored)) = reader.load_item(item_id, true).await {
                            if kinds.text {
                                if let Some(bytes) = stored
                                    .contents
                                    .iter()
                                    .find(|c| {
                                        c.mime_type == "text/plain;charset=utf-8"
                                            || c.mime_type == "text/plain"
                                    })
                                    .and_then(|c| c.value.as_deref())
                                {
                                    text_opt = Some(String::from_utf8_lossy(bytes).into_owned());
                                }
                            }
                            if text_opt.is_none() && kinds.rich_text {
                                if let Some(bytes) = stored
                                    .contents
                                    .iter()
                                    .find(|c| c.mime_type == "text/html")
                                    .and_then(|c| c.value.as_deref())
                                {
                                    text_opt = Some(richtext::html_to_text(bytes));
                                } else if let Some(bytes) = stored
                                    .contents
                                    .iter()
                                    .find(|c| c.mime_type == "text/rtf")
                                    .and_then(|c| c.value.as_deref())
                                {
                                    text_opt = Some(richtext::rtf_to_text(bytes));
                                }
                            }
                        }
                    }

                    let text = text_opt.unwrap_or(item_title);
                    let mode = decide_text_display_mode(text.len());
                    match mode {
                        TextDisplayMode::Label => {
                            label.set_text(&text);
                            label.set_visible(true);
                            scroll.set_visible(false);
                        }
                        TextDisplayMode::TextView => {
                            let buffer = text_view.buffer();
                            buffer.set_text(&text);
                            label.set_visible(false);
                            scroll.set_visible(true);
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
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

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
}
