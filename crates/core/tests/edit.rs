#![allow(clippy::unwrap_used, clippy::expect_used)]

use linuxxy_core::clock::Clock;
use linuxxy_core::content::{Content, NewItem};
use linuxxy_core::order::{PinTo, SortBy};
use linuxxy_core::store::{Edit, EditOutcome, History, HistorySettings, PinOutcome, Reason, blobs};

struct FixedClock(i64);

impl Clock for FixedClock {
    fn now_ms(&self) -> i64 {
        self.0
    }
}

fn default_settings() -> HistorySettings {
    HistorySettings {
        history_size: 200,
        max_bytes: 1024 * 1_048_576,
        sort_by: SortBy::LastCopiedAt,
        pin_to: PinTo::Top,
    }
}

fn new_item(contents: Vec<(&str, &[u8])>, title: &str) -> NewItem {
    NewItem {
        application: Some("org.gnome.TextEditor".to_string()),
        first_copied_at: 1_000,
        last_copied_at: 1_000,
        number_of_copies: 1,
        pin: None,
        title: title.to_string(),
        title_is_alias: false,
        contents: contents
            .into_iter()
            .map(|(mime, bytes)| Content {
                mime_type: mime.to_string(),
                bytes: bytes.to_vec(),
            })
            .collect(),
    }
}

#[test]
fn alias_survives_regenerate_titles_and_clearing_regenerates() {
    let dir = tempfile::tempdir().unwrap();
    let mut history = History::open(dir.path(), FixedClock(1_000), default_settings()).unwrap();
    let id = history
        .add(new_item(
            vec![("text/plain;charset=utf-8", b"   hello world   ")],
            "   hello world   ",
        ))
        .unwrap()
        .id;

    let outcome = history
        .edit(
            id,
            Edit {
                alias: Some("My Custom Alias".to_string()),
                letter: None,
                content: None,
            },
            false,
            "Image",
        )
        .unwrap();
    assert_eq!(outcome, EditOutcome::Saved);

    let items = history.store().load_items(false).unwrap();
    assert_eq!(items[0].title, "My Custom Alias");
    assert!(items[0].title_is_alias);

    // D18: an alias survives `regenerate_titles`.
    assert_eq!(history.regenerate_titles(false).unwrap(), 0);
    let items = history.store().load_items(false).unwrap();
    assert_eq!(items[0].title, "My Custom Alias");
    assert!(items[0].title_is_alias);

    // Clearing the alias sets `title_is_alias = false` and regenerates the title.
    let cleared = history
        .edit(
            id,
            Edit {
                alias: Some(String::new()),
                letter: None,
                content: None,
            },
            false,
            "Image",
        )
        .unwrap();
    assert_eq!(cleared, EditOutcome::Saved);
    let items = history.store().load_items(false).unwrap();
    assert_eq!(items[0].title, "hello world");
    assert!(!items[0].title_is_alias);
}

#[test]
fn alias_over_16384_bytes_is_cut_at_a_grapheme_boundary() {
    let dir = tempfile::tempdir().unwrap();
    let mut history = History::open(dir.path(), FixedClock(1_000), default_settings()).unwrap();
    let id = history
        .add(new_item(vec![("text/plain;charset=utf-8", b"hi")], "hi"))
        .unwrap()
        .id;

    // Each grapheme `e\u{0301}` is 3 bytes; 6,000 clusters = 18,000 bytes.
    // 16,384 / 3 = 5,461 clusters = 16,383 bytes.
    let long_alias = "e\u{0301}".repeat(6_000);
    assert_eq!(
        history
            .edit(
                id,
                Edit {
                    alias: Some(long_alias),
                    letter: None,
                    content: None,
                },
                true,
                "Image",
            )
            .unwrap(),
        EditOutcome::Saved
    );
    let items = history.store().load_items(false).unwrap();
    assert_eq!(items[0].title.len(), 16_383);
    assert!(items[0].title.ends_with("e\u{0301}"));
    assert!(items[0].title_is_alias);
}

#[test]
fn letter_change_in_edit_replaces_in_place_in_pin_order() {
    let dir = tempfile::tempdir().unwrap();
    let mut history = History::open(dir.path(), FixedClock(1_000), default_settings()).unwrap();
    let id1 = history
        .add(new_item(vec![("text/plain;charset=utf-8", b"one")], "one"))
        .unwrap()
        .id;
    let id2 = history
        .add(new_item(vec![("text/plain;charset=utf-8", b"two")], "two"))
        .unwrap()
        .id;
    assert_eq!(
        history.pin(id1, &mut |_| 0).unwrap(),
        PinOutcome::Pinned("b".to_string())
    );
    assert_eq!(
        history.pin(id2, &mut |_| 0).unwrap(),
        PinOutcome::Pinned("c".to_string())
    );
    assert_eq!(history.pin_order().unwrap(), vec!["b", "c"]);

    assert_eq!(
        history
            .edit(
                id1,
                Edit {
                    alias: None,
                    letter: Some("g".to_string()),
                    content: None,
                },
                true,
                "Image",
            )
            .unwrap(),
        EditOutcome::Saved
    );
    assert_eq!(history.pin_order().unwrap(), vec!["g", "c"]);
}

#[test]
fn content_edit_on_rich_text_replaces_rows_and_sweeps_old_blob() {
    let dir = tempfile::tempdir().unwrap();
    let mut history = History::open(dir.path(), FixedClock(1_000), default_settings()).unwrap();
    let initial_blob = vec![b'x'; 300_000];
    let old_hash = *blake3::hash(&initial_blob).as_bytes();
    let id = history
        .add(new_item(
            vec![
                ("text/html", &initial_blob),
                ("text/plain;charset=utf-8", b"old text"),
                ("text/rtf", br"{\rtf1 old text}"),
            ],
            "old text",
        ))
        .unwrap()
        .id;
    assert!(blobs::blob_path(dir.path(), &old_hash).is_file());

    // Edit to new inline text: replaces all 3 rows with 1 `text/plain;charset=utf-8`, sweeps old blob.
    assert_eq!(
        history
            .edit(
                id,
                Edit {
                    alias: None,
                    letter: None,
                    content: Some("new text".to_string()),
                },
                false,
                "Image",
            )
            .unwrap(),
        EditOutcome::Saved
    );
    assert!(!blobs::blob_path(dir.path(), &old_hash).is_file());

    let items = history.store().load_items(true).unwrap();
    assert_eq!(items[0].title, "new text");
    assert_eq!(items[0].contents.len(), 1);
    assert_eq!(items[0].contents[0].mime_type, "text/plain;charset=utf-8");
    assert_eq!(
        items[0].contents[0].hash,
        *blake3::hash(b"new text").as_bytes()
    );
    assert_eq!(
        items[0].contents[0].value.as_deref(),
        Some(b"new text".as_slice())
    );

    // Edit to a 300,000-byte payload (30 lines of 9,999 bytes + newline): lands in a blob,
    // then a subsequent edit sweeps that blob.
    let line = format!("{}\n", "a".repeat(9_999));
    let big_text = line.repeat(30);
    assert_eq!(big_text.len(), 300_000);
    let big_hash = *blake3::hash(big_text.as_bytes()).as_bytes();
    assert_eq!(
        history
            .edit(
                id,
                Edit {
                    alias: None,
                    letter: None,
                    content: Some(big_text.clone()),
                },
                false,
                "Image",
            )
            .unwrap(),
        EditOutcome::Saved
    );
    assert!(blobs::blob_path(dir.path(), &big_hash).is_file());
    assert_eq!(
        history
            .store()
            .read_content(id, "text/plain;charset=utf-8")
            .unwrap(),
        big_text.as_bytes()
    );

    assert_eq!(
        history
            .edit(
                id,
                Edit {
                    alias: None,
                    letter: None,
                    content: Some("short again".to_string()),
                },
                false,
                "Image",
            )
            .unwrap(),
        EditOutcome::Saved
    );
    assert!(!blobs::blob_path(dir.path(), &big_hash).is_file());
}

#[test]
fn refusals_for_image_long_paragraph_unsupported_and_all_or_nothing_rollback() {
    let dir = tempfile::tempdir().unwrap();
    let mut history = History::open(dir.path(), FixedClock(1_000), default_settings()).unwrap();

    // Missing item -> NotFound.
    assert_eq!(
        history
            .edit(
                999,
                Edit {
                    alias: Some("x".to_string()),
                    letter: None,
                    content: None,
                },
                false,
                "Image",
            )
            .unwrap(),
        EditOutcome::Refused(Reason::NotFound)
    );

    // Image item: alias and content refused, pin letter allowed.
    let img_id = history
        .add(new_item(vec![("image/png", b"\x89PNG")], "Image"))
        .unwrap()
        .id;
    history.pin(img_id, &mut |_| 0).unwrap();
    assert_eq!(
        history
            .edit(
                img_id,
                Edit {
                    alias: Some("photo".to_string()),
                    letter: None,
                    content: None,
                },
                false,
                "Image",
            )
            .unwrap(),
        EditOutcome::Refused(Reason::ImageAlias)
    );
    assert_eq!(
        history
            .edit(
                img_id,
                Edit {
                    alias: None,
                    letter: None,
                    content: Some("text".to_string()),
                },
                false,
                "Image",
            )
            .unwrap(),
        EditOutcome::Refused(Reason::ImageContent)
    );
    assert_eq!(
        history
            .edit(
                img_id,
                Edit {
                    alias: None,
                    letter: Some("m".to_string()),
                    content: None,
                },
                false,
                "Image",
            )
            .unwrap(),
        EditOutcome::Saved
    );

    // Files-only item: content edit refused as UnsupportedContent.
    let files_id = history
        .add(new_item(vec![("text/uri-list", b"file:///a")], "file:///a"))
        .unwrap()
        .id;
    assert_eq!(
        history
            .edit(
                files_id,
                Edit {
                    alias: None,
                    letter: None,
                    content: Some("edited".to_string()),
                },
                false,
                "Image",
            )
            .unwrap(),
        EditOutcome::Refused(Reason::UnsupportedContent)
    );

    // Paragraph boundary: 10,000 bytes is accepted, 10,001 bytes is refused.
    let p_10000 = vec![b'p'; 10_000];
    let ok_id = history
        .add(new_item(
            vec![("text/plain;charset=utf-8", &p_10000)],
            "10000",
        ))
        .unwrap()
        .id;
    assert_eq!(
        history
            .edit(
                ok_id,
                Edit {
                    alias: None,
                    letter: None,
                    content: Some("updated".to_string()),
                },
                false,
                "Image",
            )
            .unwrap(),
        EditOutcome::Saved
    );

    let p_10001 = vec![b'q'; 10_001];
    let long_id = history
        .add(new_item(
            vec![("text/plain;charset=utf-8", &p_10001)],
            "10001",
        ))
        .unwrap()
        .id;
    assert_eq!(
        history
            .edit(
                long_id,
                Edit {
                    alias: None,
                    letter: None,
                    content: Some("denied".to_string()),
                },
                false,
                "Image",
            )
            .unwrap(),
        EditOutcome::Refused(Reason::ParagraphTooLong)
    );

    // All-or-nothing: alias + bad letter on unpinned `ok_id` leaves the alias unapplied.
    assert_eq!(
        history
            .edit(
                ok_id,
                Edit {
                    alias: Some("Should Not Stick".to_string()),
                    letter: Some("k".to_string()),
                    content: None,
                },
                false,
                "Image",
            )
            .unwrap(),
        EditOutcome::Refused(Reason::Letter)
    );
    let items = history.store().load_items(false).unwrap();
    let ok_item = items.iter().find(|i| i.id == ok_id).unwrap();
    assert_eq!(ok_item.title, "updated");
    assert!(!ok_item.title_is_alias);

    // §16.5: Edit Debug prints lengths only, never the text.
    let secret = Edit {
        alias: Some("top-secret-alias".to_string()),
        letter: Some("a".to_string()),
        content: Some("top-secret-body".to_string()),
    };
    let dbg = format!("{secret:?}");
    assert!(!dbg.contains("top-secret"));
    assert!(dbg.contains("16"));
    assert!(dbg.contains("15"));
}

// Phase-2.1 test review 9: a `\r` before `\n` counts in its paragraph, so 9,999 bytes + `\r` is
// editable and 10,000 bytes + `\r` is not.
#[test]
fn carriage_return_counts_toward_the_paragraph_limit() {
    let dir = tempfile::tempdir().unwrap();
    let mut history = History::open(dir.path(), FixedClock(1_000), default_settings()).unwrap();
    let edit = Edit {
        alias: None,
        letter: None,
        content: Some("new".to_string()),
    };

    let mut fits = vec![b'f'; 9_999];
    fits.extend_from_slice(b"\r\nshort");
    let fits_id = history
        .add(new_item(vec![("text/plain;charset=utf-8", &fits)], "fits"))
        .unwrap()
        .id;
    assert_eq!(
        history.edit(fits_id, edit.clone(), false, "Image").unwrap(),
        EditOutcome::Saved
    );

    let mut over = vec![b'o'; 10_000];
    over.extend_from_slice(b"\r\nshort");
    let over_id = history
        .add(new_item(vec![("text/plain;charset=utf-8", &over)], "over"))
        .unwrap()
        .id;
    assert_eq!(
        history.edit(over_id, edit, false, "Image").unwrap(),
        EditOutcome::Refused(Reason::ParagraphTooLong)
    );
}

// Phase-2.1 security review L3: a content edit that grows the store past its budget trims the
// oldest unpinned items, never the edited one.
#[test]
fn a_content_edit_over_budget_trims_other_items_and_keeps_the_edited_one() {
    let dir = tempfile::tempdir().unwrap();
    let mut settings = default_settings();
    settings.max_bytes = 100_000;
    let mut history = History::open(dir.path(), FixedClock(1_000), settings).unwrap();
    let mut old = new_item(vec![("text/plain;charset=utf-8", &[b'a'; 40_000])], "old");
    old.last_copied_at = 1_000;
    let old_id = history.add(old).unwrap().id;
    let mut edited = new_item(vec![("text/plain;charset=utf-8", b"small")], "small");
    edited.last_copied_at = 2_000;
    let edited_id = history.add(edited).unwrap().id;

    let outcome = history
        .edit(
            edited_id,
            Edit {
                alias: None,
                letter: None,
                content: Some("e".repeat(80_000)),
            },
            false,
            "Image",
        )
        .unwrap();
    assert_eq!(outcome, EditOutcome::Saved);
    let ids: Vec<i64> = history
        .store()
        .load_items(false)
        .unwrap()
        .iter()
        .map(|item| item.id)
        .collect();
    assert_eq!(
        ids,
        vec![edited_id],
        "item {old_id} was trimmed for the budget"
    );
}
