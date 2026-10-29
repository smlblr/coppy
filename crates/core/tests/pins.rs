#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::atomic::{AtomicI64, Ordering};

use coppy_core::clock::Clock;
use coppy_core::content::{Content, NewItem};
use coppy_core::order::{
    DEFAULT_RESERVED_SHORTCUTS, OrderKey, PinTo, SortBy, base_letter, display_order, free_letters,
    number_keys, pin_alphabet,
};
use coppy_core::store::{ContentKinds, History, HistorySettings, PinOutcome, blobs};

const TEXT_PLAIN_STORED: &str = "text/plain;charset=utf-8";
const URI_LIST: &str = "text/uri-list";

struct TestClock(AtomicI64);

impl TestClock {
    fn new(now: i64) -> Self {
        Self(AtomicI64::new(now))
    }
}

impl Clock for &TestClock {
    fn now_ms(&self) -> i64 {
        self.0.fetch_add(1, Ordering::SeqCst)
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

fn text_item(text: &str, first: i64, last: i64, copies: i64) -> NewItem {
    NewItem {
        application: Some("org.gnome.TextEditor".to_string()),
        first_copied_at: first,
        last_copied_at: last,
        number_of_copies: copies,
        pin: None,
        title: text.to_string(),
        title_is_alias: false,
        contents: vec![Content {
            mime_type: TEXT_PLAIN_STORED.to_string(),
            bytes: text.as_bytes().to_vec(),
        }],
    }
}

#[test]
fn base_letter_and_pin_alphabet_match_maccy_rules() {
    assert_eq!(base_letter("<Alt>p"), Some('p'));
    assert_eq!(base_letter("<Alt>BackSpace"), None);
    assert_eq!(base_letter("<Control>space"), None);
    assert_eq!(base_letter("<Primary><Shift>K"), Some('k'));
    assert_eq!(base_letter("F5"), None);
    assert_eq!(base_letter(""), None);

    let default_alpha = pin_alphabet(&DEFAULT_RESERVED_SHORTCUTS);
    assert_eq!(
        default_alpha,
        vec![
            'b', 'c', 'd', 'f', 'g', 'h', 'i', 'j', 'k', 'l', 'm', 'n', 'o', 'r', 's', 't', 'u',
            'x', 'y', '\'', '-', '.', '/', ';', '=', '[', '\\', ']'
        ]
    );
    assert_eq!(default_alpha.len(), 28);
    assert!(!default_alpha.contains(&'p'));
    assert!(!default_alpha.contains(&'e'), "Alt+E edits (TASK-2.3.4-R7)");

    let alt_k_alpha = pin_alphabet(&["<Alt>k", "<Alt>BackSpace", "<Control>space"]);
    assert_eq!(alt_k_alpha.len(), 28);
    assert!(alt_k_alpha.contains(&'p'));
    assert!(!alt_k_alpha.contains(&'k'));
}

#[test]
fn pinning_uses_pick_handles_21_items_and_ignores_already_pinned() {
    let temp = tempfile::tempdir().unwrap();
    let clock = TestClock::new(1_000);
    let mut history = History::open(temp.path(), &clock, default_settings()).unwrap();

    assert_eq!(history.pin(999, &mut |_| 0).unwrap(), PinOutcome::NotFound);

    let mut ids = Vec::new();
    for i in 0..29 {
        let out = history
            .add(text_item(&format!("item-{i}"), i, i, 1))
            .unwrap();
        ids.push(out.id);
    }

    // Pick the last free letter each time (reverse alphabetical order) to prove `pick` is used
    // rather than always taking index 0.
    let mut assigned = Vec::new();
    for (step, &id) in ids.iter().enumerate() {
        let mut pick_calls = 0usize;
        let outcome = history
            .pin(id, &mut |n| {
                pick_calls += 1;
                n - 1
            })
            .unwrap();
        if step < 28 {
            assert_eq!(pick_calls, 1);
            let PinOutcome::Pinned(letter) = outcome else {
                panic!("expected Pinned at step {step}");
            };
            assert_eq!(letter.len(), 1);
            assigned.push(letter);
        } else {
            assert_eq!(pick_calls, 0);
            assert_eq!(outcome, PinOutcome::Pinned(String::new()));
        }
    }

    assert_eq!(assigned.len(), 28);
    assert_eq!(assigned[0], "]", "the last free key is the last symbol");
    assert_eq!(assigned[27], "b");
    assert_eq!(history.pin_order().unwrap(), assigned);
    assert!(!history.pin_order().unwrap().iter().any(|s| s.is_empty()));

    // Pinning an already pinned item changes nothing.
    let before_order = history.pin_order().unwrap();
    assert_eq!(
        history.pin(ids[0], &mut |_| 0).unwrap(),
        PinOutcome::AlreadyPinned
    );
    assert_eq!(history.pin_order().unwrap(), before_order);
}

#[test]
fn unpin_removes_letter_only_when_unheld() {
    let temp = tempfile::tempdir().unwrap();
    let clock = TestClock::new(1_000);
    let mut history = History::open(temp.path(), &clock, default_settings()).unwrap();

    let id1 = history.add(text_item("one", 1, 1, 1)).unwrap().id;
    let id2 = history.add(text_item("two", 2, 2, 1)).unwrap().id;
    let id3 = history.add(text_item("three", 3, 3, 1)).unwrap().id;

    assert!(!history.unpin(id1).unwrap());
    assert!(!history.unpin(999).unwrap());

    assert_eq!(
        history.pin(id1, &mut |_| 0).unwrap(),
        PinOutcome::Pinned("b".to_string())
    );
    assert_eq!(
        history.pin(id2, &mut |_| 0).unwrap(),
        PinOutcome::Pinned("c".to_string())
    );
    assert_eq!(history.pin_order().unwrap(), vec!["b", "c"]);

    // Construct duplicate held letter 'b' on id3 via SQL as specified in TASK-2.1.3 Criterion 2.
    history
        .store()
        .connection()
        .execute("UPDATE items SET pin = 'b' WHERE id = ?1", [id3])
        .unwrap();

    // Unpinning id1 must keep 'b' in pin_order because id3 still holds 'b'.
    assert!(history.unpin(id1).unwrap());
    assert_eq!(history.pin_order().unwrap(), vec!["b", "c"]);

    // Unpinning id3 now drops 'b' because no item holds 'b' anymore.
    assert!(history.unpin(id3).unwrap());
    assert_eq!(history.pin_order().unwrap(), vec!["c"]);
}

#[test]
fn delete_removes_row_letter_and_blob_and_returns_false_for_unknown() {
    let temp = tempfile::tempdir().unwrap();
    let clock = TestClock::new(1_000);
    let mut history = History::open(temp.path(), &clock, default_settings()).unwrap();

    assert!(!history.delete(4242).unwrap());

    let big_bytes = vec![b'x'; 300_000];
    let hash = *blake3::hash(&big_bytes).as_bytes();
    let blob_file = blobs::blob_path(temp.path(), &hash);

    let id = history
        .add(NewItem {
            application: None,
            first_copied_at: 10,
            last_copied_at: 10,
            number_of_copies: 1,
            pin: None,
            title: "big".to_string(),
            title_is_alias: false,
            contents: vec![Content {
                mime_type: TEXT_PLAIN_STORED.to_string(),
                bytes: big_bytes,
            }],
        })
        .unwrap()
        .id;

    assert!(blob_file.is_file());
    assert_eq!(
        history.pin(id, &mut |_| 0).unwrap(),
        PinOutcome::Pinned("b".to_string())
    );
    assert_eq!(history.pin_order().unwrap(), vec!["b"]);

    assert!(history.delete(id).unwrap());
    assert!(history.store().load_items(false).unwrap().is_empty());
    assert!(history.pin_order().unwrap().is_empty());
    assert!(!blob_file.exists());
    assert!(!history.delete(id).unwrap());
}

#[test]
fn move_pin_reorders_lettered_pins_and_keeps_empty_pin_after() {
    let temp = tempfile::tempdir().unwrap();
    let clock = TestClock::new(1_000);
    let mut history = History::open(temp.path(), &clock, default_settings()).unwrap();

    let id_b = history.add(text_item("b-item", 1, 1, 1)).unwrap().id;
    let id_c = history.add(text_item("c-item", 2, 2, 1)).unwrap().id;
    let id_d = history.add(text_item("d-item", 3, 3, 1)).unwrap().id;
    let id_empty = history.add(text_item("empty-pin", 4, 4, 1)).unwrap().id;

    assert_eq!(
        history.pin(id_b, &mut |_| 0).unwrap(),
        PinOutcome::Pinned("b".to_string())
    );
    assert_eq!(
        history.pin(id_c, &mut |_| 0).unwrap(),
        PinOutcome::Pinned("c".to_string())
    );
    assert_eq!(
        history.pin(id_d, &mut |_| 0).unwrap(),
        PinOutcome::Pinned("d".to_string())
    );
    history
        .store()
        .connection()
        .execute("UPDATE items SET pin = '' WHERE id = ?1", [id_empty])
        .unwrap();

    assert_eq!(history.pin_order().unwrap(), vec!["b", "c", "d"]);
    assert!(!history.move_pin(0, 0).unwrap());
    assert!(!history.move_pin(10, 0).unwrap());

    assert!(history.move_pin(0, 2).unwrap());
    assert_eq!(history.pin_order().unwrap(), vec!["c", "d", "b"]);

    let summaries = history.summaries().unwrap();
    let ids: Vec<i64> = summaries.iter().map(|s| s.id).collect();
    assert_eq!(ids, vec![id_c, id_d, id_b, id_empty]);
}

#[test]
fn set_pin_letter_replaces_in_place_appends_from_empty_and_refuses_invalid() {
    let temp = tempfile::tempdir().unwrap();
    let clock = TestClock::new(1_000);
    let mut history = History::open(temp.path(), &clock, default_settings()).unwrap();

    let id_b = history.add(text_item("b", 1, 1, 1)).unwrap().id;
    let id_c = history.add(text_item("c", 2, 2, 1)).unwrap().id;
    let id_d = history.add(text_item("d", 3, 3, 1)).unwrap().id;
    let id_unpinned = history.add(text_item("u", 4, 4, 1)).unwrap().id;
    let id_empty = history.add(text_item("e", 5, 5, 1)).unwrap().id;

    history.pin(id_b, &mut |_| 0).unwrap();
    history.pin(id_c, &mut |_| 0).unwrap();
    history.pin(id_d, &mut |_| 0).unwrap();
    history
        .store()
        .connection()
        .execute("UPDATE items SET pin = '' WHERE id = ?1", [id_empty])
        .unwrap();

    assert_eq!(history.pin_order().unwrap(), vec!["b", "c", "d"]);

    // Replace in place: c -> k yields ["b", "k", "d"]
    assert!(history.set_pin_letter(id_c, "k").unwrap());
    assert_eq!(history.pin_order().unwrap(), vec!["b", "k", "d"]);

    // Refuse already-same letter
    assert!(!history.set_pin_letter(id_c, "k").unwrap());
    // Refuse held letter
    assert!(!history.set_pin_letter(id_c, "b").unwrap());
    // Refuse reserved letters and removed shortcut letter 'p'
    for bad in ["a", "q", "v", "w", "z", "p", "", "bc"] {
        assert!(!history.set_pin_letter(id_c, bad).unwrap(), "bad={bad:?}");
    }
    // Refuse non-pinned or unknown item
    assert!(!history.set_pin_letter(id_unpinned, "m").unwrap());
    assert!(!history.set_pin_letter(9999, "m").unwrap());

    // From "" to "m" appends "m"
    assert!(history.set_pin_letter(id_empty, "m").unwrap());
    assert_eq!(history.pin_order().unwrap(), vec!["b", "k", "d", "m"]);

    // Verify free_letters reflects current held set
    let held: Vec<String> = history
        .summaries()
        .unwrap()
        .into_iter()
        .filter_map(|s| s.pin)
        .collect();
    let free = free_letters(history.pin_alphabet(), &held);
    assert!(free.contains(&'c'));
    assert!(!free.contains(&'k'));
}

#[test]
fn number_keys_assigns_1_to_9_to_first_nine_unpinned_only() {
    let mut top_rows = vec![(101, true), (102, true)];
    for id in 1..=10 {
        top_rows.push((id, false));
    }
    assert_eq!(top_rows.len(), 12);
    let expected: Vec<(i64, u8)> = (1..=9).map(|i| (i, i as u8)).collect();
    assert_eq!(number_keys(&top_rows), expected);

    let mut bottom_rows: Vec<(i64, bool)> = (1..=10).map(|id| (id, false)).collect();
    bottom_rows.push((101, true));
    bottom_rows.push((102, true));
    assert_eq!(number_keys(&bottom_rows), expected);

    let filtered = vec![(101, true), (5, false), (8, false), (102, true), (9, false)];
    assert_eq!(number_keys(&filtered), vec![(5, 1), (8, 2), (9, 3)]);
}

#[test]
fn summaries_matches_display_order_across_30_items_and_redacts_debug() {
    let temp = tempfile::tempdir().unwrap();
    let clock = TestClock::new(1_000);
    let mut history = History::open(temp.path(), &clock, default_settings()).unwrap();

    for i in 1..=30i64 {
        let mut contents = vec![Content {
            mime_type: TEXT_PLAIN_STORED.to_string(),
            bytes: format!("secret-title-{i}").into_bytes(),
        }];
        if i % 3 == 0 {
            contents.push(Content {
                mime_type: "text/html".to_string(),
                bytes: b"<b>bold</b>".to_vec(),
            });
        }
        if i % 5 == 0 {
            contents.push(Content {
                mime_type: URI_LIST.to_string(),
                bytes: b"file:///tmp/a\r\n".to_vec(),
            });
        }
        let id = history
            .add(NewItem {
                application: Some("app.id".to_string()),
                first_copied_at: i * 10,
                last_copied_at: (31 - i) * 10,
                number_of_copies: (i * 7) % 13 + 1,
                pin: None,
                title: format!("secret-title-{i}"),
                title_is_alias: false,
                contents,
            })
            .unwrap()
            .id;
        if i <= 5 {
            history.pin(id, &mut |_| 0).unwrap();
        }
    }

    for sort_by in [
        SortBy::LastCopiedAt,
        SortBy::FirstCopiedAt,
        SortBy::NumberOfCopies,
    ] {
        for pin_to in [PinTo::Top, PinTo::Bottom] {
            history.set_settings(HistorySettings {
                history_size: 200,
                max_bytes: 1024 * 1_048_576,
                sort_by,
                pin_to,
            });
            let summaries = history.summaries().unwrap();
            assert_eq!(summaries.len(), 30);

            let items = history.store().load_items(false).unwrap();
            let keys: Vec<OrderKey> = items
                .iter()
                .map(|it| OrderKey {
                    id: it.id,
                    pin: it.pin.clone(),
                    first_copied_at: it.first_copied_at,
                    last_copied_at: it.last_copied_at,
                    number_of_copies: it.number_of_copies,
                })
                .collect();
            let expected_ids = display_order(&keys, &history.pin_order().unwrap(), sort_by, pin_to);
            let actual_ids: Vec<i64> = summaries.iter().map(|s| s.id).collect();
            assert_eq!(
                actual_ids, expected_ids,
                "sort_by={sort_by:?} pin_to={pin_to:?}"
            );

            for s in &summaries {
                let dbg = format!("{s:?}");
                assert!(!dbg.contains(&s.title), "Debug output leaked title: {dbg}");
                if s.id == 15 {
                    assert_eq!(
                        s.kinds,
                        ContentKinds {
                            text: true,
                            rich_text: true,
                            image: false,
                            files: true,
                        }
                    );
                }
            }
        }
    }
}
