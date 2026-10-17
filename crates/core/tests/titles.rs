//! `History::regenerate_titles` — the §5.3 rule 6 round trip, alias and image protection, and a
//! blob-backed text item (TASK-1.2.2).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;

use linuxxy_core::clock::Clock;
use linuxxy_core::content::{Content, NewItem};
use linuxxy_core::order::{PinTo, SortBy};
use linuxxy_core::store::{History, HistorySettings};
use linuxxy_core::title;

struct TestClock(i64);

impl Clock for TestClock {
    fn now_ms(&self) -> i64 {
        self.0
    }
}

fn open(dir: &Path) -> History {
    History::open(
        dir,
        TestClock(0),
        HistorySettings {
            history_size: 200,
            max_bytes: 1024 * 1_048_576,
            sort_by: SortBy::LastCopiedAt,
            pin_to: PinTo::Top,
        },
    )
    .unwrap()
}

fn content(mime_type: &str, bytes: &[u8]) -> Content {
    Content {
        mime_type: mime_type.to_string(),
        bytes: bytes.to_vec(),
    }
}

fn item(contents: Vec<Content>, title: &str, title_is_alias: bool) -> NewItem {
    NewItem {
        application: None,
        first_copied_at: 0,
        last_copied_at: 0,
        number_of_copies: 1,
        pin: None,
        title: title.to_string(),
        title_is_alias,
        contents,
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

fn png(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    bytes.extend_from_slice(&13u32.to_be_bytes());
    bytes.extend_from_slice(b"IHDR");
    bytes.extend_from_slice(&width.to_be_bytes());
    bytes.extend_from_slice(&height.to_be_bytes());
    bytes.extend_from_slice(&[8, 6, 0, 0, 0]);
    bytes
}

#[test]
fn regeneration_round_trips_a_text_item() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    let mut history = open(&dir);

    let contents = vec![content("text/plain;charset=utf-8", b"   foo")];
    let initial = title::generate(&contents, "", true, "Image");
    assert_eq!(initial, "\u{00B7}\u{00B7}\u{00B7}foo");
    history.add(item(contents, &initial, false)).unwrap();

    assert_eq!(history.regenerate_titles(false).unwrap(), 1);
    assert_eq!(titles(&history), vec!["foo"]);
    assert_eq!(history.regenerate_titles(true).unwrap(), 1);
    assert_eq!(titles(&history), vec!["\u{00B7}\u{00B7}\u{00B7}foo"]);
    assert_eq!(history.regenerate_titles(true).unwrap(), 0);
}

#[test]
fn aliases_and_image_items_are_never_regenerated() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    let mut history = open(&dir);

    history
        .add(item(
            vec![content("text/plain;charset=utf-8", b"   foo")],
            "my alias",
            true,
        ))
        .unwrap();
    let image = vec![content("image/png", &png(2, 2))];
    let image_title = title::generate(&image, "", true, "Image");
    assert_eq!(image_title, "Image \u{00B7} 2\u{00D7}2");
    history.add(item(image, &image_title, false)).unwrap();

    assert_eq!(history.regenerate_titles(false).unwrap(), 0);
    assert_eq!(
        titles(&history),
        vec!["my alias", "Image \u{00B7} 2\u{00D7}2"]
    );
    assert_eq!(history.regenerate_titles(true).unwrap(), 0);
}

#[test]
fn a_blob_backed_text_regenerates_from_its_blob() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("linuxxy");
    let mut history = open(&dir);

    let text = format!("  {}a", "a".repeat(300_000));
    let contents = vec![content("text/plain;charset=utf-8", text.as_bytes())];
    let initial = title::generate(&contents, "", true, "Image");
    assert!(initial.starts_with("\u{00B7}\u{00B7}"));
    history.add(item(contents, &initial, false)).unwrap();

    assert_eq!(history.regenerate_titles(false).unwrap(), 1);
    // rule 3 cuts first, rule 5 trims after: the two spaces held two of the 1,000 graphemes
    assert_eq!(titles(&history), vec!["a".repeat(998)]);
}
