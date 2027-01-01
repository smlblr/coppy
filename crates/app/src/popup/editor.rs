//! Item editor dialog for SCR-03 (TASK-2.3.5; PROJECT-PLAN §5.11).
//!
//! Stock `AdwDialog` presented over the popup window allowing title (alias),
//! pin letter, and plain-text editing without Coppy-specific stylesheet rules.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use coppy_core::order;
use coppy_core::richtext::{html_to_text, rtf_to_text};
use coppy_core::store::{Edit, EditOutcome, Reason, StoredContent, StoredItem, Summary};
use coppy_desktop::store_worker::{Snapshot, StoreReaderHandle, StoreWorkerHandle};
use gettextrs::gettext;
use gtk4::gdk;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;

use super::PopupController;

const TEXT_PLAIN_STORED: &str = "text/plain;charset=utf-8";
const HTML: &str = "text/html";
const RTF_NAMES: [&str; 2] = ["text/rtf", "application/rtf"];
const FILE_LIST_STORED: &str = "text/uri-list";

/// Check if any newline-delimited paragraph exceeds 10,000 bytes (§5.11).
/// Carriage return characters before newline count towards the paragraph length.
pub fn has_oversized_paragraph(text: &str) -> bool {
    text.split('\n').any(|p| p.len() > 10_000)
}

/// The kind of item being edited in SCR-03.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemEditorKind {
    Text { pinned: bool, rich_text: bool },
    Image { pinned: bool },
    File { pinned: bool },
}

/// Visible fields and controls determined for this item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditorFields {
    pub show_title: bool,
    pub show_key: bool,
    pub show_content: bool,
    pub rich_text_warning: bool,
    pub oversized_note: bool,
    pub non_editable_note: bool,
    pub content_editable: bool,
}

/// Determine field visibility and editability based on item kind and paragraph length.
pub fn determine_fields(kind: ItemEditorKind, oversized_paragraph: bool) -> EditorFields {
    match kind {
        ItemEditorKind::Text { pinned, rich_text } => EditorFields {
            show_title: true,
            show_key: pinned,
            show_content: true,
            rich_text_warning: rich_text,
            oversized_note: oversized_paragraph,
            non_editable_note: false,
            content_editable: !oversized_paragraph,
        },
        ItemEditorKind::Image { pinned } => EditorFields {
            show_title: false,
            show_key: pinned,
            show_content: false,
            rich_text_warning: false,
            oversized_note: false,
            non_editable_note: true,
            content_editable: false,
        },
        ItemEditorKind::File { pinned } => EditorFields {
            show_title: true,
            show_key: pinned,
            show_content: false,
            rich_text_warning: false,
            oversized_note: false,
            non_editable_note: true,
            content_editable: false,
        },
    }
}

/// Initial snapshot of values loaded into the editor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InitialEditorState {
    pub title: String,
    pub letter: Option<String>,
    pub content: Option<String>,
    pub content_editable: bool,
    pub is_image: bool,
}

/// Current state read from widget entries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurrentEditorState {
    pub title: String,
    pub letter: Option<String>,
    pub content: Option<String>,
}

/// Computes an `Edit` containing only the fields that actually changed (§5.11; Criterion 2).
pub fn compute_edit_diff(initial: &InitialEditorState, current: &CurrentEditorState) -> Edit {
    let alias = if initial.is_image {
        None
    } else if current.title != initial.title {
        Some(current.title.clone())
    } else {
        None
    };

    let letter = if current.letter != initial.letter {
        current.letter.clone()
    } else {
        None
    };

    let content = if initial.content_editable && initial.content.is_some() {
        if current.content != initial.content {
            current.content.clone()
        } else {
            None
        }
    } else {
        None
    };

    Edit {
        alias,
        letter,
        content,
    }
}

/// Compute free pin letters choices, keeping the item's current letter included.
pub fn compute_key_choices(
    current_letter: Option<&str>,
    alphabet: &[char],
    held_letters: &[String],
) -> Vec<String> {
    let mut free = order::free_letters(alphabet, held_letters);
    if let Some(curr) = current_letter {
        if !curr.is_empty() {
            if let Some(c) = curr.chars().next() {
                if !free.contains(&c) {
                    free.push(c);
                    free.sort_by_key(|ch| {
                        alphabet.iter().position(|a| a == ch).unwrap_or(usize::MAX)
                    });
                }
            }
        }
    }
    free.into_iter().map(|c| c.to_string()).collect()
}

/// Extract editor data from summary and optionally loaded StoredItem contents.
pub fn extract_editor_data(
    summary: &Summary,
    contents: Option<&[StoredContent]>,
    alphabet: &[char],
    held_letters: &[String],
) -> (ItemEditorKind, InitialEditorState, Vec<String>) {
    let is_image = summary.kinds.image
        || contents
            .map(|c| c.iter().any(|item| item.mime_type.starts_with("image/")))
            .unwrap_or(false);

    let is_file = !is_image
        && (summary.kinds.files
            || contents
                .map(|c| c.iter().any(|item| item.mime_type == FILE_LIST_STORED))
                .unwrap_or(false));

    let is_rich = summary.kinds.rich_text
        || contents
            .map(|c| {
                c.iter().any(|item| {
                    item.mime_type == HTML || RTF_NAMES.contains(&item.mime_type.as_str())
                })
            })
            .unwrap_or(false);

    let pinned = summary.pin.is_some();
    let current_letter = summary.pin.clone();

    let kind = if is_image {
        ItemEditorKind::Image { pinned }
    } else if is_file {
        ItemEditorKind::File { pinned }
    } else {
        ItemEditorKind::Text {
            pinned,
            rich_text: is_rich,
        }
    };

    let content_text = if let Some(items) = contents {
        if let Some(c) = items.iter().find(|i| i.mime_type == TEXT_PLAIN_STORED) {
            c.value
                .as_ref()
                .map(|b| String::from_utf8_lossy(b).into_owned())
        } else if let Some(c) = items.iter().find(|i| i.mime_type == HTML) {
            c.value.as_ref().map(|b| html_to_text(b))
        } else if let Some(c) = items
            .iter()
            .find(|i| RTF_NAMES.contains(&i.mime_type.as_str()))
        {
            c.value.as_ref().map(|b| rtf_to_text(b))
        } else {
            None
        }
    } else if !is_image && !is_file {
        Some(summary.title.clone())
    } else {
        None
    };

    let oversized = content_text
        .as_deref()
        .map(has_oversized_paragraph)
        .unwrap_or(false);
    let fields = determine_fields(kind, oversized);

    let key_choices = if pinned {
        compute_key_choices(current_letter.as_deref(), alphabet, held_letters)
    } else {
        Vec::new()
    };

    let initial = InitialEditorState {
        title: summary.title.clone(),
        letter: current_letter,
        content: content_text,
        content_editable: fields.content_editable,
        is_image,
    };

    (kind, initial, key_choices)
}

/// The one representation the editor shows: plain text, else the HTML or RTF it derives text from.
fn editable_type(contents: &[StoredContent]) -> Option<&str> {
    let first = |wanted: &[&str]| {
        contents
            .iter()
            .map(|content| content.mime_type.as_str())
            .find(|name| wanted.contains(name))
    };
    first(&[TEXT_PLAIN_STORED])
        .or_else(|| first(&[HTML]))
        .or_else(|| first(&RTF_NAMES))
}

/// The item with only its editable representation's bytes: an item may carry 64 MiB of others.
async fn load_editable(reader: &StoreReaderHandle, item_id: i64) -> Option<StoredItem> {
    let mut item = reader.load_item(item_id, false).await.ok().flatten()?;
    if let Some(mime_type) = editable_type(&item.contents).map(str::to_owned) {
        let bytes = reader.read_content(item_id, &mime_type).await.ok()?;
        for content in &mut item.contents {
            if content.mime_type == mime_type {
                content.value = Some(bytes);
                break;
            }
        }
    }
    Some(item)
}

/// Constructs and presents the SCR-03 Item Editor dialog.
#[allow(clippy::too_many_arguments)]
pub fn open_item_editor(
    controller: PopupController,
    item_id: i64,
    summary: Summary,
    worker: Option<StoreWorkerHandle>,
    reader: Option<StoreReaderHandle>,
    snapshot: Option<Arc<Snapshot>>,
    alphabet: Vec<char>,
    show_special_symbols: bool,
    image_label: String,
) {
    let ctrl_for_async = controller.clone();

    // Async loader for item content
    glib::MainContext::ref_thread_default().spawn_local(async move {
        let loaded_item: Option<StoredItem> = if let Some(r) = reader {
            load_editable(&r, item_id).await
        } else {
            None
        };

        let held_letters: Vec<String> = snapshot
            .map(|s| s.rows.iter().filter_map(|r| r.pin.clone()).collect())
            .unwrap_or_default();

        let (kind, initial, key_choices) = extract_editor_data(
            &summary,
            loaded_item.as_ref().map(|i| i.contents.as_slice()),
            &alphabet,
            &held_letters,
        );

        present_dialog(
            &ctrl_for_async,
            item_id,
            kind,
            initial,
            key_choices,
            worker,
            show_special_symbols,
            image_label,
        );
    });
}

#[allow(clippy::too_many_arguments)]
fn present_dialog(
    controller: &PopupController,
    item_id: i64,
    kind: ItemEditorKind,
    initial: InitialEditorState,
    key_choices: Vec<String>,
    worker: Option<StoreWorkerHandle>,
    show_special_symbols: bool,
    image_label: String,
) {
    let oversized = initial
        .content
        .as_deref()
        .map(has_oversized_paragraph)
        .unwrap_or(false);
    let fields = determine_fields(kind, oversized);

    let dialog = adw::Dialog::builder()
        .title(gettext("Edit item"))
        .content_width(540)
        .content_height(360)
        .can_close(true)
        .build();

    let toolbar_view = adw::ToolbarView::new();
    let header_bar = adw::HeaderBar::new();

    let cancel_button = gtk4::Button::with_label(&gettext("Cancel"));
    let save_button = gtk4::Button::with_label(&gettext("Save"));
    save_button.add_css_class("suggested-action");

    header_bar.pack_start(&cancel_button);
    header_bar.pack_end(&save_button);
    toolbar_view.add_top_bar(&header_bar);

    let page = adw::PreferencesPage::new();

    // Group 1: Title and Key rows
    let group1 = adw::PreferencesGroup::new();

    let entry_row = if fields.show_title {
        let row = adw::EntryRow::builder().title(gettext("Title")).build();
        row.set_text(&initial.title);
        group1.add(&row);
        Some(row)
    } else {
        None
    };

    let combo_row = if fields.show_key {
        let string_list = gtk4::StringList::new(&[]);
        for choice in &key_choices {
            string_list.append(choice);
        }
        let row = adw::ComboRow::builder()
            .title(gettext("Key"))
            .model(&string_list)
            .build();

        // Select initial letter if present
        if let Some(ref curr) = initial.letter {
            if let Some(pos) = key_choices.iter().position(|c| c == curr) {
                row.set_selected(pos as u32);
            }
        }

        // When selection changes, remove error class
        let r_clone = row.clone();
        row.connect_selected_notify(move |_| {
            r_clone.remove_css_class("error");
        });

        group1.add(&row);
        Some(row)
    } else {
        None
    };

    if fields.show_title || fields.show_key {
        page.add(&group1);
    }

    // Group 2: Content or notes
    let group2 = adw::PreferencesGroup::new();

    if fields.non_editable_note {
        let note = gtk4::Label::builder()
            .label(gettext("Non-editable content (image or file)"))
            .wrap(true)
            .halign(gtk4::Align::Start)
            .build();
        note.add_css_class("dim-label");
        group2.add(&note);
    }

    if fields.rich_text_warning {
        let warning = gtk4::Label::builder()
            .label(gettext("Editing will discard all formatting."))
            .wrap(true)
            .halign(gtk4::Align::Start)
            .build();
        warning.add_css_class("warning");
        group2.add(&warning);
    }

    if fields.oversized_note {
        let note = gtk4::Label::builder()
            .label(gettext(
                "Text contains paragraphs that are too long to edit.",
            ))
            .wrap(true)
            .halign(gtk4::Align::Start)
            .build();
        note.add_css_class("dim-label");
        group2.add(&note);
    }

    let text_view = if fields.show_content {
        group2.set_title(&gettext("Content"));

        let tv = gtk4::TextView::new();
        tv.set_left_margin(12);
        tv.set_right_margin(12);
        tv.set_top_margin(12);
        tv.set_bottom_margin(12);
        tv.set_wrap_mode(gtk4::WrapMode::WordChar);
        tv.set_editable(fields.content_editable);

        if let Some(ref text) = initial.content {
            tv.buffer().set_text(text);
        }

        let scrolled = gtk4::ScrolledWindow::builder()
            .child(&tv)
            .min_content_height(140)
            .propagate_natural_height(true)
            .build();

        let frame = gtk4::Frame::builder().child(&scrolled).build();
        group2.add(&frame);
        Some(tv)
    } else {
        None
    };

    if fields.show_content
        || fields.non_editable_note
        || fields.rich_text_warning
        || fields.oversized_note
    {
        page.add(&group2);
    }

    toolbar_view.set_content(Some(&page));
    dialog.set_child(Some(&toolbar_view));

    // Save action closure
    let initial_rc = Rc::new(initial);
    let key_choices_rc = Rc::new(key_choices);
    let dialog_weak = dialog.downgrade();
    let entry_weak = entry_row.as_ref().map(|e| e.downgrade());
    let combo_weak = combo_row.as_ref().map(|c| c.downgrade());
    let tv_weak = text_view.as_ref().map(|t| t.downgrade());
    let worker_rc = Rc::new(RefCell::new(worker));

    let save_fn = {
        let initial_rc = initial_rc.clone();
        let key_choices_rc = key_choices_rc.clone();
        let dialog_weak = dialog_weak.clone();
        let entry_weak = entry_weak.clone();
        let combo_weak = combo_weak.clone();
        let tv_weak = tv_weak.clone();
        let worker_rc = worker_rc.clone();
        let image_label = image_label.clone();

        Rc::new(move || {
            let Some(d) = dialog_weak.upgrade() else {
                return;
            };

            let title = entry_weak
                .as_ref()
                .and_then(|e| e.upgrade())
                .map(|e| e.text().to_string())
                .unwrap_or_else(|| initial_rc.title.clone());

            let letter = combo_weak
                .as_ref()
                .and_then(|c| c.upgrade())
                .map(|c| {
                    let idx = c.selected() as usize;
                    key_choices_rc.get(idx).cloned().unwrap_or_else(String::new)
                })
                .or_else(|| initial_rc.letter.clone());

            let content = tv_weak
                .as_ref()
                .and_then(|t| t.upgrade())
                .map(|t| {
                    let buf = t.buffer();
                    let start = buf.start_iter();
                    let end = buf.end_iter();
                    buf.text(&start, &end, false).to_string()
                })
                .or_else(|| initial_rc.content.clone());

            let current = CurrentEditorState {
                title,
                letter,
                content,
            };

            let diff = compute_edit_diff(&initial_rc, &current);

            // If nothing changed, close immediately
            if diff.alias.is_none() && diff.letter.is_none() && diff.content.is_none() {
                d.close();
                return;
            }

            let Some(w) = worker_rc.borrow().clone() else {
                d.close();
                return;
            };

            let d_inner = d.clone();
            let combo_inner = combo_weak.as_ref().and_then(|c| c.upgrade());
            let img_label = image_label.clone();

            glib::MainContext::ref_thread_default().spawn_local(async move {
                match w.edit(item_id, diff, show_special_symbols, img_label).await {
                    Ok(EditOutcome::Saved) => {
                        d_inner.close();
                    }
                    Ok(EditOutcome::Refused(Reason::Letter)) => {
                        if let Some(ref combo) = combo_inner {
                            combo.add_css_class("error");
                        }
                    }
                    Ok(EditOutcome::Refused(Reason::NotFound)) => {
                        d_inner.close();
                    }
                    Ok(EditOutcome::Refused(reason)) => {
                        debug_assert!(false, "unexpected edit refusal: {reason:?}");
                        tracing::warn!(?reason, "unexpected edit refusal");
                        d_inner.close();
                    }
                    Err(err) => {
                        tracing::error!(kind = err.kind(), "store edit error");
                    }
                }
            });
        })
    };

    // Connect cancel & save buttons
    let d_cancel = dialog.clone();
    cancel_button.connect_clicked(move |_| {
        d_cancel.close();
    });

    let s_save = save_fn.clone();
    save_button.connect_clicked(move |_| {
        s_save();
    });

    // Keyboard controller on dialog: Ctrl+Return saves, Escape cancels (default)
    let key_ctrl = gtk4::EventControllerKey::new();
    key_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);
    let s_key = save_fn;
    key_ctrl.connect_key_pressed(move |_, keyval, _keycode, state| {
        if state.contains(gdk::ModifierType::CONTROL_MASK)
            && (keyval == gdk::Key::Return || keyval == gdk::Key::KP_Enter)
        {
            s_key();
            glib::Propagation::Stop
        } else {
            glib::Propagation::Proceed
        }
    });
    dialog.add_controller(key_ctrl);

    // Track dialog open/close lifecycle on PopupController
    controller.set_dialog_open(true);
    controller.update_window_height();

    let ctrl_for_close = controller.clone();
    dialog.connect_closed(move |_| {
        ctrl_for_close.set_dialog_open(false);
        ctrl_for_close.update_window_height();
        ctrl_for_close.focus_search_entry();
    });

    dialog.present(Some(&controller.window()));
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used)]
    use super::*;

    #[test]
    fn test_oversized_paragraph_rule() {
        let normal_10k = "a".repeat(10_000);
        assert!(!has_oversized_paragraph(&normal_10k));

        let oversized_10k_plus_1 = "a".repeat(10_001);
        assert!(has_oversized_paragraph(&oversized_10k_plus_1));

        let crlf_10k = format!("{}\r\nrest", "a".repeat(10_000));
        assert!(has_oversized_paragraph(&crlf_10k));

        let multi_paragraph = format!("short\n{}\nshort", "a".repeat(10_001));
        assert!(has_oversized_paragraph(&multi_paragraph));
    }

    #[test]
    fn the_editor_reads_only_the_representation_it_shows() {
        use coppy_desktop::store_worker::ReaderRequest;

        let content = |mime_type: &str| StoredContent {
            mime_type: mime_type.to_string(),
            hash: [0; 32],
            size: 4,
            value: None,
        };
        let cases: [(&[&str], Option<&str>); 5] = [
            (
                &[HTML, TEXT_PLAIN_STORED, "image/png"],
                Some(TEXT_PLAIN_STORED),
            ),
            (&["text/rtf", HTML], Some(HTML)),
            (&["application/rtf", "text/rtf"], Some("application/rtf")),
            (&["image/png"], None),
            (&[], None),
        ];
        for (types, wanted) in cases {
            let (tx, rx) = async_channel::unbounded();
            let reader = StoreReaderHandle::new_mock(tx);
            let contents: Vec<_> = types.iter().map(|name| content(name)).collect();
            let answers = std::thread::spawn(move || {
                let mut read = Vec::new();
                while let Ok(request) = rx.recv_blocking() {
                    match request {
                        ReaderRequest::LoadItem {
                            with_values, reply, ..
                        } => {
                            assert!(!with_values, "every representation was read");
                            let item = StoredItem {
                                id: 1,
                                application: None,
                                first_copied_at: 0,
                                last_copied_at: 0,
                                number_of_copies: 1,
                                pin: None,
                                title: String::new(),
                                title_is_alias: false,
                                contents: contents.clone(),
                            };
                            let _ = reply.send_blocking(Ok(Some(item)));
                        }
                        ReaderRequest::ReadContent {
                            mime_type, reply, ..
                        } => {
                            read.push(mime_type);
                            let _ = reply.send_blocking(Ok(b"text".to_vec()));
                        }
                        _ => panic!("unexpected request"),
                    }
                }
                read
            });
            let item = glib::MainContext::new()
                .block_on(load_editable(&reader, 1))
                .expect("the item");
            drop(reader);
            let read = answers.join().expect("the reader thread");
            assert_eq!(read, wanted.into_iter().collect::<Vec<_>>());
            let filled: Vec<_> = item
                .contents
                .iter()
                .filter(|content| content.value.is_some())
                .map(|content| content.mime_type.as_str())
                .collect();
            assert_eq!(filled, wanted.into_iter().collect::<Vec<_>>());
        }
    }

    #[test]
    fn test_field_set_per_item_kind() {
        // Text unpinned
        let f1 = determine_fields(
            ItemEditorKind::Text {
                pinned: false,
                rich_text: false,
            },
            false,
        );
        assert!(f1.show_title);
        assert!(!f1.show_key);
        assert!(f1.show_content);
        assert!(!f1.rich_text_warning);
        assert!(!f1.oversized_note);
        assert!(!f1.non_editable_note);
        assert!(f1.content_editable);

        // Text pinned
        let f2 = determine_fields(
            ItemEditorKind::Text {
                pinned: true,
                rich_text: false,
            },
            false,
        );
        assert!(f2.show_title);
        assert!(f2.show_key);
        assert!(f2.show_content);
        assert!(!f2.rich_text_warning);

        // Rich text
        let f3 = determine_fields(
            ItemEditorKind::Text {
                pinned: false,
                rich_text: true,
            },
            false,
        );
        assert!(f3.rich_text_warning);
        assert!(f3.content_editable);

        // Text oversized
        let f4 = determine_fields(
            ItemEditorKind::Text {
                pinned: true,
                rich_text: false,
            },
            true,
        );
        assert!(f4.oversized_note);
        assert!(!f4.content_editable);

        // Image pinned
        let f5 = determine_fields(ItemEditorKind::Image { pinned: true }, false);
        assert!(!f5.show_title);
        assert!(f5.show_key);
        assert!(!f5.show_content);
        assert!(f5.non_editable_note);
        assert!(!f5.content_editable);

        // Image unpinned
        let f6 = determine_fields(ItemEditorKind::Image { pinned: false }, false);
        assert!(!f6.show_title);
        assert!(!f6.show_key);
        assert!(!f6.show_content);
        assert!(f6.non_editable_note);

        // File pinned
        let f7 = determine_fields(ItemEditorKind::File { pinned: true }, false);
        assert!(f7.show_title);
        assert!(f7.show_key);
        assert!(!f7.show_content);
        assert!(f7.non_editable_note);
    }

    #[test]
    fn test_compute_edit_diff() {
        let initial = InitialEditorState {
            title: "Original Title".to_string(),
            letter: Some("A".to_string()),
            content: Some("Original Content".to_string()),
            content_editable: true,
            is_image: false,
        };

        // No change
        let current_same = CurrentEditorState {
            title: "Original Title".to_string(),
            letter: Some("A".to_string()),
            content: Some("Original Content".to_string()),
        };
        let diff_none = compute_edit_diff(&initial, &current_same);
        assert_eq!(diff_none.alias, None);
        assert_eq!(diff_none.letter, None);
        assert_eq!(diff_none.content, None);

        // Title changed
        let current_alias = CurrentEditorState {
            title: "New Alias".to_string(),
            letter: Some("A".to_string()),
            content: Some("Original Content".to_string()),
        };
        let diff_alias = compute_edit_diff(&initial, &current_alias);
        assert_eq!(diff_alias.alias, Some("New Alias".to_string()));
        assert_eq!(diff_alias.letter, None);
        assert_eq!(diff_alias.content, None);

        // Title cleared
        let current_empty_alias = CurrentEditorState {
            title: "".to_string(),
            letter: Some("A".to_string()),
            content: Some("Original Content".to_string()),
        };
        let diff_empty_alias = compute_edit_diff(&initial, &current_empty_alias);
        assert_eq!(diff_empty_alias.alias, Some("".to_string()));

        // Letter changed
        let current_letter = CurrentEditorState {
            title: "Original Title".to_string(),
            letter: Some("B".to_string()),
            content: Some("Original Content".to_string()),
        };
        let diff_letter = compute_edit_diff(&initial, &current_letter);
        assert_eq!(diff_letter.alias, None);
        assert_eq!(diff_letter.letter, Some("B".to_string()));
        assert_eq!(diff_letter.content, None);

        // Content changed
        let current_content = CurrentEditorState {
            title: "Original Title".to_string(),
            letter: Some("A".to_string()),
            content: Some("Modified Content".to_string()),
        };
        let diff_content = compute_edit_diff(&initial, &current_content);
        assert_eq!(diff_content.alias, None);
        assert_eq!(diff_content.letter, None);
        assert_eq!(diff_content.content, Some("Modified Content".to_string()));

        // Read-only content changed (should not send content)
        let mut initial_readonly = initial.clone();
        initial_readonly.content_editable = false;
        let diff_ro = compute_edit_diff(&initial_readonly, &current_content);
        assert_eq!(diff_ro.content, None);

        // Image item title change attempted (should never send alias)
        let mut initial_img = initial;
        initial_img.is_image = true;
        let diff_img = compute_edit_diff(&initial_img, &current_alias);
        assert_eq!(diff_img.alias, None);
    }

    #[test]
    fn test_compute_key_choices() {
        use coppy_core::order;

        let alphabet =
            order::pin_alphabet(&["<Alt>p", "<Alt>BackSpace", "<Control>space", "<Alt>b"]);
        assert!(
            !alphabet.contains(&'p'),
            "reserved Alt+P letter 'p' must be excluded"
        );
        assert!(
            !alphabet.contains(&'b'),
            "reserved Alt+B letter 'b' must be excluded"
        );

        let held = vec!["c".to_string(), "d".to_string()];

        // Current is "c" (already held)
        let choices = compute_key_choices(Some("c"), &alphabet, &held);
        assert!(
            choices.contains(&"c".to_string()),
            "current letter must be preserved"
        );
        assert!(
            !choices.contains(&"d".to_string()),
            "other held letter must be excluded"
        );
        assert!(
            !choices.contains(&"p".to_string()),
            "reserved letter 'p' must not be offered"
        );
        assert!(
            !choices.contains(&"b".to_string()),
            "reserved letter 'b' must not be offered"
        );

        // Current is "e" (free in alphabet)
        let choices_e = compute_key_choices(Some("e"), &alphabet, &held);
        assert!(choices_e.contains(&"e".to_string()));
        assert!(!choices_e.contains(&"c".to_string()));
        assert!(!choices_e.contains(&"d".to_string()));
        assert!(!choices_e.contains(&"p".to_string()));
        assert!(!choices_e.contains(&"b".to_string()));
    }
}
