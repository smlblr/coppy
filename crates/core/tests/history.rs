//! `History` — dedup, merge, trimming, display order and pin-order repair (TASK-1.1.3).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};

use linuxxy_core::clock::Clock;
use linuxxy_core::content::{Content, NewItem};
use linuxxy_core::order::{PinTo, SortBy};
use linuxxy_core::store::{History, HistorySettings};

struct TestClock(AtomicI64);

impl TestClock {
    fn new(now: i64) -> Self {
        Self(AtomicI64::new(now))
    }
}

impl Clock for TestClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::Relaxed)
    }
}

fn settings(history_size: u16) -> HistorySettings {
    HistorySettings {
        history_size,
        max_bytes: 1024 * 1_048_576,
        sort_by: SortBy::LastCopiedAt,
        pin_to: PinTo::Top,
    }
}

fn open(dir: &Path, history_size: u16) -> History {
    History::open(dir, TestClock::new(0), settings(history_size)).unwrap()
}

fn text_item(text: &str, last_copied_at: i64) -> NewItem {
    NewItem {
        application: Some("org.example.App".to_string()),
        first_copied_at: last_copied_at,
        last_copied_at,
        number_of_copies: 1,
        pin: None,
        title: text.to_string(),
        title_is_alias: false,
        contents: vec![Content {
            mime_type: "text/plain;charset=utf-8".to_string(),
            bytes: text.as_bytes().to_vec(),
        }],
    }
}

fn content(mime_type: &str, bytes: &[u8]) -> Content {
    Content {
        mime_type: mime_type.to_string(),
        bytes: bytes.to_vec(),
    }
}

fn titles(history: &History) -> Vec<String> {
    history
        .store()
        .load_items(false)
        .unwrap()
        .into_iter()
        .map(|item| item.title)
        .collect()
}

fn blob_file(dir: &Path, bytes: &[u8]) -> PathBuf {
    let hex = blake3::hash(bytes).to_hex().to_string();
    dir.join("blobs").join(&hex[..2]).join(&hex)
}

fn blob_files(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for fan_out in std::fs::read_dir(dir.join("blobs")).unwrap() {
        let fan_out = fan_out.unwrap();
        if fan_out.file_type().unwrap().is_dir() {
            for file in std::fs::read_dir(fan_out.path()).unwrap() {
                files.push(file.unwrap().path());
            }
        }
    }
    files
}

fn pin_order_of(history: &History) -> Option<String> {
    history
        .store()
        .connection()
        .query_row(
            "SELECT value FROM meta WHERE key = 'pin_order'",
            [],
            |row| row.get(0),
        )
        .ok()
}

#[test]
fn re_copying_the_same_text_merges_into_one_row() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    let mut history = open(&dir, 200);

    let first = history.add(text_item("same", 1_000)).unwrap();
    assert!(!first.merged);
    let second = history.add(text_item("same", 2_000)).unwrap();
    assert!(second.merged);
    assert!(second.id > first.id, "the merged row is new (§5.13 D17)");

    let items = history.store().load_items(false).unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].id, second.id);
    assert_eq!(items[0].number_of_copies, 2);
    assert_eq!(items[0].last_copied_at, 2_000);
}

#[test]
fn a_copy_carrying_a_subset_of_types_merges_and_a_superset_does_not() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    let mut history = open(&dir, 200);

    // old: text + html; the new copy carries only the text → merges
    let mut old = text_item("body", 1_000);
    old.contents.push(content("text/html", b"<b>body</b>"));
    assert!(!history.add(old).unwrap().merged);
    assert!(history.add(text_item("body", 2_000)).unwrap().merged);

    // the other way a new type the existing row lacks → no merge
    let mut wider = text_item("body", 3_000);
    wider.contents.push(content("text/html", b"<b>body</b>"));
    wider.contents.push(content("text/x-custom", b"extra"));
    assert!(!history.add(wider).unwrap().merged);

    assert_eq!(history.store().load_items(false).unwrap().len(), 2);
}

#[test]
fn a_differing_transient_content_does_not_prevent_the_merge() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    let mut history = open(&dir, 200);

    let mut old = text_item("body", 1_000);
    old.contents
        .push(content("chromium/x-source-url", b"page-a"));
    history.add(old).unwrap();

    let mut new = text_item("body", 2_000);
    new.contents
        .push(content("chromium/x-source-url", b"page-b"));
    assert!(history.add(new).unwrap().merged);

    let items = history.store().load_items(false).unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].contents.len(), 2);
    assert_eq!(
        history
            .store()
            .read_content(items[0].id, "chromium/x-source-url")
            .unwrap(),
        b"page-a".to_vec(),
        "the merged contents are the old item's"
    );
}

#[test]
fn the_supersede_search_prefers_a_pinned_match_under_either_pin_position() {
    // Both insertion orders: a newest-id-first search that ignores pins must fail one of them.
    for (pin_to, pinned_inserted_first) in [
        (PinTo::Top, false),
        (PinTo::Bottom, false),
        (PinTo::Top, true),
        (PinTo::Bottom, true),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("linuxxy");
        let mut history = History::open(
            &dir,
            TestClock::new(0),
            HistorySettings {
                history_size: 200,
                max_bytes: 1024 * 1_048_576,
                sort_by: SortBy::LastCopiedAt,
                pin_to,
            },
        )
        .unwrap();

        // Two equal-content rows exist only by construction — real adds would merge them.
        let mut pinned_item = text_item("same", 1_000);
        pinned_item.pin = Some("b".to_string());
        pinned_item.number_of_copies = 5;
        if pinned_inserted_first {
            history.store().insert_item(&pinned_item).unwrap();
        }
        let unpinned = history
            .store()
            .insert_item(&text_item("same", 5_000))
            .unwrap();
        if !pinned_inserted_first {
            history.store().insert_item(&pinned_item).unwrap();
        }

        let outcome = history.add(text_item("same", 9_000)).unwrap();
        assert!(outcome.merged, "{pin_to:?}");

        let items = history.store().load_items(false).unwrap();
        assert_eq!(
            items.len(),
            2,
            "{pin_to:?}: the pinned row was replaced, the other stays"
        );
        let merged_row = items
            .iter()
            .find(|item| item.last_copied_at == 9_000)
            .unwrap();
        assert_eq!(merged_row.pin.as_deref(), Some("b"), "{pin_to:?}");
        assert_eq!(
            merged_row.number_of_copies, 6,
            "{pin_to:?}: the pinned item's copies were summed"
        );
        assert_eq!(
            items
                .iter()
                .find(|item| item.id == unpinned)
                .unwrap()
                .number_of_copies,
            1,
            "{pin_to:?}: the unpinned duplicate is untouched"
        );
    }
}

#[test]
fn the_merge_transfers_every_field_of_5_2() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    let mut history = open(&dir, 200);

    let mut old = text_item("same", 1_000);
    old.application = Some("old-app".to_string());
    old.title = "old title".to_string();
    old.title_is_alias = true;
    old.pin = Some("b".to_string());
    old.number_of_copies = 4;
    old.contents.push(content("text/html", b"<b>same</b>"));
    history.add(old).unwrap();

    let mut new = text_item("same", 2_500);
    new.application = Some("new-app".to_string());
    new.title = "new title".to_string();
    new.title_is_alias = false;
    new.number_of_copies = 3;
    assert!(history.add(new).unwrap().merged);

    let items = history.store().load_items(true).unwrap();
    assert_eq!(items.len(), 1);
    let stored = &items[0];
    // contents come from the old item — bytes and all — not from the new copy
    assert_eq!(stored.contents.len(), 2);
    assert_eq!(
        stored
            .contents
            .iter()
            .map(|content| content.mime_type.as_str())
            .collect::<Vec<_>>(),
        ["text/plain;charset=utf-8", "text/html"]
    );
    assert_eq!(
        history
            .store()
            .read_content(stored.id, "text/html")
            .unwrap(),
        b"<b>same</b>".to_vec()
    );
    assert_eq!(stored.first_copied_at, 1_000);
    assert_eq!(stored.pin.as_deref(), Some("b"));
    assert_eq!(stored.number_of_copies, 7);
    assert_eq!(stored.title, "old title");
    assert!(stored.title_is_alias);
    assert_eq!(stored.application.as_deref(), Some("old-app"));
    assert_eq!(
        stored.last_copied_at, 2_500,
        "last_copied_at stays the new item's"
    );
}

#[test]
fn a_merged_pin_keeps_its_letter_and_pin_order() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    let mut history = open(&dir, 200);

    let mut pinned = text_item("same", 1_000);
    pinned.pin = Some("b".to_string());
    history.add(pinned).unwrap();
    history
        .store()
        .connection()
        .execute(
            "INSERT INTO meta (key, value) VALUES ('pin_order', '[\"b\"]')",
            [],
        )
        .unwrap();

    assert!(history.add(text_item("same", 2_000)).unwrap().merged);
    let stored = &history.store().load_items(false).unwrap()[0];
    assert_eq!(stored.pin.as_deref(), Some("b"));
    assert_eq!(pin_order_of(&history).as_deref(), Some("[\"b\"]"));
}

#[test]
fn trimming_keeps_every_pin_and_the_newest_unpinned() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    let mut history = open(&dir, 3);

    for (index, letter) in ["b", "c", "d"].iter().enumerate() {
        let mut item = text_item(&format!("pinned {letter}"), 100 + index as i64);
        item.pin = Some((*letter).to_string());
        history.add(item).unwrap();
    }
    for index in 0..5 {
        history
            .add(text_item(&format!("unpinned {index}"), 1_000 + index))
            .unwrap();
    }

    let items = history.store().load_items(false).unwrap();
    assert_eq!(items.iter().filter(|item| item.pin.is_some()).count(), 3);
    let unpinned: Vec<&str> = items
        .iter()
        .filter(|item| item.pin.is_none())
        .map(|item| item.title.as_str())
        .collect();
    assert_eq!(unpinned, ["unpinned 2", "unpinned 3", "unpinned 4"]);
}

#[test]
fn history_size_one_leaves_exactly_the_new_item() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    let mut history = open(&dir, 1);

    history.add(text_item("first", 1_000)).unwrap();
    history.add(text_item("second", 2_000)).unwrap();

    let items = history.store().load_items(false).unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].title, "second");
}

#[test]
fn sorting_by_number_of_copies_trims_the_least_copied() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    let mut history = History::open(
        &dir,
        TestClock::new(0),
        HistorySettings {
            history_size: 2,
            max_bytes: 1024 * 1_048_576,
            sort_by: SortBy::NumberOfCopies,
            pin_to: PinTo::Top,
        },
    )
    .unwrap();

    let mut many = text_item("many", 1_000);
    many.number_of_copies = 5;
    history.add(many).unwrap();
    let mut few = text_item("few", 2_000);
    few.number_of_copies = 1;
    history.add(few).unwrap();
    let mut mid = text_item("mid", 3_000);
    mid.number_of_copies = 3;
    history.add(mid).unwrap();

    let titles = titles(&history);
    assert_eq!(titles.len(), 2);
    assert!(titles.contains(&"many".to_string()));
    assert!(titles.contains(&"mid".to_string()));
    assert!(!titles.contains(&"few".to_string()));
}

#[test]
fn a_merge_keeps_one_blob_and_sweeps_the_discarded_copy() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    let mut history = open(&dir, 200);

    let payload_old = vec![0xAB; 300_000];
    let mut old = text_item("body", 1_000);
    old.contents
        .push(content("application/x-big", &payload_old));
    history.add(old).unwrap();
    let old_blob = blob_file(&dir, &payload_old);
    assert!(old_blob.is_file());

    // the new copy carries the same text plus a transient big payload the old item lacks
    let discarded = vec![0xCD; 300_000];
    let mut new = text_item("body", 2_000);
    new.contents
        .push(content("chromium/x-source-url", &discarded));
    assert!(history.add(new).unwrap().merged);

    assert_eq!(
        blob_files(&dir).len(),
        1,
        "only the referenced blob survives; the discarded copy's is swept after the commit"
    );
    assert_eq!(std::fs::read(&old_blob).unwrap(), payload_old);
    let stored = history.store().load_items(false).unwrap();
    assert_eq!(stored[0].contents.len(), 2);
}

#[test]
fn start_up_trims_to_history_size_and_pins_stay() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    {
        let mut history = open(&dir, 5);
        for (index, letter) in ["b", "c"].iter().enumerate() {
            let mut item = text_item(&format!("pin {letter}"), index as i64);
            item.pin = Some((*letter).to_string());
            history.add(item).unwrap();
        }
        for index in 0..5 {
            history
                .add(text_item(&format!("unpinned {index}"), 100 + index))
                .unwrap();
        }
    }

    let history = open(&dir, 2);
    let items = history.store().load_items(false).unwrap();
    assert_eq!(items.iter().filter(|item| item.pin.is_some()).count(), 2);
    let unpinned: Vec<&str> = items
        .iter()
        .filter(|item| item.pin.is_none())
        .map(|item| item.title.as_str())
        .collect();
    assert_eq!(unpinned, ["unpinned 3", "unpinned 4"]);
}

#[test]
fn pin_order_is_repaired_at_open() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    {
        let mut history = open(&dir, 200);
        for letter in ["b", "c"] {
            let mut item = text_item(&format!("pin {letter}"), 1);
            item.pin = Some(letter.to_string());
            history.add(item).unwrap();
        }
        history
            .store()
            .connection()
            .execute(
                "INSERT INTO meta (key, value) VALUES ('pin_order', '[\"z\",\"b\",\"b\",\"\"]')",
                [],
            )
            .unwrap();
    }

    let history = open(&dir, 200);
    assert_eq!(pin_order_of(&history).as_deref(), Some("[\"b\",\"c\"]"));
}

#[test]
fn a_malformed_pin_order_is_treated_as_empty_and_repaired() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    {
        let mut history = open(&dir, 200);
        let mut item = text_item("pinned", 1);
        item.pin = Some("b".to_string());
        history.add(item).unwrap();
        history
            .store()
            .connection()
            .execute(
                "INSERT INTO meta (key, value) VALUES ('pin_order', 'not json')",
                [],
            )
            .unwrap();
    }

    let history = open(&dir, 200);
    assert_eq!(pin_order_of(&history).as_deref(), Some("[\"b\"]"));
}

#[test]
fn repair_writes_pin_order_back_only_when_something_changed() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    {
        let mut history = open(&dir, 200);
        history.add(text_item("plain", 1)).unwrap();
    }

    let history = open(&dir, 200);
    assert_eq!(pin_order_of(&history), None, "no pins, no pin_order row");
}

#[test]
fn re_copying_an_item_at_capacity_keeps_every_other_item() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    let mut history = open(&dir, 3);

    history.add(text_item("a", 1_000)).unwrap();
    history.add(text_item("b", 2_000)).unwrap();
    history.add(text_item("c", 3_000)).unwrap();
    // §5.2 deletes the superseded row before trimming, so it never takes one of the places.
    assert!(history.add(text_item("b", 4_000)).unwrap().merged);

    let mut kept = titles(&history);
    kept.sort();
    assert_eq!(kept, ["a", "b", "c"]);
}

#[test]
fn a_pinned_add_does_not_count_against_the_unpinned_cap() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    let mut history = open(&dir, 2);

    history.add(text_item("a", 1_000)).unwrap();
    history.add(text_item("b", 2_000)).unwrap();
    let mut pinned = text_item("p", 3_000);
    pinned.pin = Some("b".to_string());
    history.add(pinned).unwrap();

    let mut kept = titles(&history);
    kept.sort();
    assert_eq!(
        kept,
        ["a", "b", "p"],
        "cap is history_size for a pinned item"
    );
}

#[test]
fn re_copying_a_pin_at_capacity_keeps_both_unpinned_items() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    let mut history = open(&dir, 2);

    let mut pinned = text_item("p", 500);
    pinned.pin = Some("b".to_string());
    history.add(pinned).unwrap();
    history.add(text_item("a", 1_000)).unwrap();
    history.add(text_item("b", 2_000)).unwrap();
    // the merge makes the new item pinned, so the cap is history_size, not history_size - 1
    assert!(history.add(text_item("p", 3_000)).unwrap().merged);

    let mut kept = titles(&history);
    kept.sort();
    assert_eq!(kept, ["a", "b", "p"]);
}

#[test]
fn the_same_text_with_different_html_does_not_merge() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    let mut history = open(&dir, 200);

    let mut old = text_item("body", 1_000);
    old.contents.push(content("text/html", b"<b>body</b>"));
    history.add(old).unwrap();
    let mut new = text_item("body", 2_000);
    new.contents.push(content("text/html", b"<i>other</i>"));

    assert!(
        !history.add(new).unwrap().merged,
        "a type present in both with different bytes is not a superset match"
    );
    assert_eq!(titles(&history).len(), 2);
}

#[test]
fn milestone_gate_7_size_five_two_pins_eighth_copy() {
    // MILESTONE-1-PLAN §6 item 7, with its own numbers.
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    let mut history = open(&dir, 5);

    for (index, letter) in ["b", "c"].iter().enumerate() {
        let mut item = text_item(&format!("pinned {letter}"), 100 + index as i64);
        item.pin = Some((*letter).to_string());
        history.add(item).unwrap();
    }
    for index in 0..8 {
        history
            .add(text_item(&format!("unpinned {index}"), 1_000 + index))
            .unwrap();
    }

    let items = history.store().load_items(false).unwrap();
    assert_eq!(items.iter().filter(|item| item.pin.is_some()).count(), 2);
    let unpinned: Vec<&str> = items
        .iter()
        .filter(|item| item.pin.is_none())
        .map(|item| item.title.as_str())
        .collect();
    assert_eq!(
        unpinned,
        [
            "unpinned 3",
            "unpinned 4",
            "unpinned 5",
            "unpinned 6",
            "unpinned 7"
        ]
    );
}

#[test]
fn a_lowered_history_size_applies_at_the_next_add() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    let mut history = open(&dir, 200);
    for index in 0..4 {
        history
            .add(text_item(&format!("item {index}"), 1_000 + index))
            .unwrap();
    }

    history.set_settings(settings(2));
    history.add(text_item("item 4", 2_000)).unwrap();

    let items = history.store().load_items(false).unwrap();
    let titles: Vec<&str> = items.iter().map(|item| item.title.as_str()).collect();
    assert_eq!(titles, ["item 3", "item 4"]);
}

#[test]
fn a_content_stays_readable_by_hash_after_its_item_merges_into_a_new_id() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    let mut history = open(&dir, 200);
    let mime = "text/plain;charset=utf-8";
    let large = "x".repeat(300_000);

    for text in ["small", large.as_str()] {
        let first = history.add(text_item(text, 1_000)).unwrap();
        let hash = history
            .store()
            .load_item(first.id, false)
            .unwrap()
            .unwrap()
            .contents[0]
            .hash;
        let second = history.add(text_item(text, 2_000)).unwrap();
        assert!(second.merged && second.id != first.id);

        assert!(history.store().read_content(first.id, mime).is_err());
        assert_eq!(
            history.store().read_content_by_hash(&hash, mime).unwrap(),
            text.as_bytes()
        );
    }
}

/// What a selection offers comes back through §4.3's normalisation as a recapture: it must merge
/// into the item it came from, whichever RTF name that item stored (§5.2, §5.7; M2 test review 1).
#[test]
fn a_write_back_recapture_merges_into_its_item_for_every_kind() {
    use linuxxy_core::content::{Group, choose_types};
    use linuxxy_core::select::{OfferSource, write_back_offer};
    let plain = |t: &[u8]| content("text/plain;charset=utf-8", t);
    let cases: Vec<(&str, Vec<Content>)> = vec![
        ("plain text", vec![plain(b"rich")]),
        (
            "html",
            vec![plain(b"rich"), content("text/html", b"<b>rich</b>")],
        ),
        (
            "text/rtf",
            vec![plain(b"rich"), content("text/rtf", b"{\\rtf1 rich}")],
        ),
        (
            "application/rtf",
            vec![plain(b"rich"), content("application/rtf", b"{\\rtf1 rich}")],
        ),
        (
            "image",
            vec![content("image/png", b"\x89PNG\r\n\x1a\n-not-decoded-here")],
        ),
        (
            "files",
            vec![
                plain(b"/tmp/a.txt"),
                content("text/uri-list", b"file:///tmp/a.txt\r\n"),
            ],
        ),
    ];
    for (case, kind) in cases {
        let dir = tempfile::tempdir().unwrap();
        let mut history = open(dir.path(), 100);
        let mut original = text_item("rich", 1_000);
        original.contents = kind;
        history.add(original).unwrap();
        let stored = history.store().load_items(true).unwrap().remove(0);

        let offer = write_back_offer(&stored, false);
        let offered: Vec<String> = offer.iter().map(|e| e.mime_type.clone()).collect();
        let contents = choose_types(&offered, &[Group::Text, Group::Images, Group::Files])
            .into_iter()
            .map(|chosen| {
                let entry = offer
                    .iter()
                    .find(|e| e.mime_type == chosen.read_as)
                    .unwrap();
                let bytes = match &entry.source {
                    OfferSource::Stored { mime_type } => stored
                        .contents
                        .iter()
                        .find(|c| &c.mime_type == mime_type)
                        .and_then(|c| c.value.clone())
                        .unwrap(),
                    OfferSource::Derived(bytes) => bytes.clone(),
                    other => panic!("unexpected source {other:?}"),
                };
                content(&chosen.stored_as, &bytes)
            })
            .collect();
        let mut recapture = text_item("rich", 2_000);
        recapture.contents = contents;
        history.add(recapture).unwrap();

        let items = history.store().load_items(false).unwrap();
        assert_eq!(items.len(), 1, "{case}: the recapture added a row");
        assert_eq!(items[0].number_of_copies, 2, "{case}");
    }
}
