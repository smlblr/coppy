//! Integration test for the `linuxxy-fixture` generator (TASK-1.3.4; PROJECT-PLAN §14).
#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "../examples/linuxxy_fixture.rs"]
mod linuxxy_fixture;

use std::collections::HashSet;
use std::os::unix::fs::PermissionsExt;

use linuxxy_core::clock::SystemClock;
use linuxxy_core::order::{PinTo, SortBy};
use linuxxy_core::store::{DB_FILENAME, History, HistorySettings, Store};

#[test]
fn fixture_generator_produces_expected_store_shape() {
    let temp = tempfile::tempdir().expect("tempdir");
    let dir_str = temp.path().to_str().expect("utf8 path").to_string();

    let config = linuxxy_fixture::parse_args(vec![
        "--dir".to_string(),
        dir_str,
        "--items".to_string(),
        "300".to_string(),
        "--pins".to_string(),
        "20".to_string(),
        "--seed".to_string(),
        "42".to_string(),
    ])
    .expect("parse args");

    linuxxy_fixture::generate_fixture(&config).expect("generate fixture");

    let db_path = temp.path().join(DB_FILENAME);
    let mode = std::fs::metadata(&db_path)
        .expect("db metadata")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600, "database file must be 0600");

    // Reopen with History::open at history_size = u16::MAX and verify no row was trimmed.
    let history = History::open(
        temp.path(),
        SystemClock,
        HistorySettings {
            history_size: u16::MAX,
            max_bytes: linuxxy_core::store::STORE_BYTES_CEILING,
            sort_by: SortBy::LastCopiedAt,
            pin_to: PinTo::Top,
        },
    )
    .expect("reopen with History::open");

    let items = history
        .store()
        .load_items(true)
        .expect("load items with values");
    let unpinned_count = items.iter().filter(|i| i.pin.is_none()).count();
    let pinned_count = items.iter().filter(|i| i.pin.is_some()).count();
    assert_eq!(unpinned_count, 300);
    assert_eq!(pinned_count, 20);

    let mut texts = HashSet::new();
    for item in &items {
        assert_eq!(item.contents.len(), 1);
        assert_eq!(item.contents[0].mime_type, "text/plain;charset=utf-8");
        let bytes = item.contents[0].value.as_ref().expect("inline value");
        let text = String::from_utf8(bytes.clone()).expect("valid utf-8");
        assert!(texts.insert(text), "every generated text must be distinct");
        assert!(
            !item.title.is_empty(),
            "every generated item must have a title"
        );
    }
    drop(history);

    // Store::open_in runs quick_check on open.
    let store = Store::open_in(temp.path()).expect("Store::open_in passes quick_check");
    drop(store);

    let conn = rusqlite::Connection::open(&db_path).expect("open sqlite");
    let pin_order_json: String = conn
        .query_row("SELECT value FROM meta WHERE key = 'pin_order'", [], |r| {
            r.get(0)
        })
        .expect("read meta.pin_order");
    let pin_order: Vec<String> = serde_json::from_str(&pin_order_json).expect("valid json");
    let expected_letters: Vec<String> = (0..20u8)
        .map(|i| char::from(b'a' + i).to_string())
        .collect();
    assert_eq!(pin_order, expected_letters);
}
