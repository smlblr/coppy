//! `capture::on_selection_changed` — §5.1 end to end over an in-memory reader: the rule order,
//! reader errors, the cap, the C-009 group check, the write-error pause, the redacted `Debug`
//! and the log canary (TASK-1.2.3).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use linuxxy_core::capture::{
    CaptureOutcome, MAX_CAPTURE_TYPES, MAX_TYPE_BYTES, ReadError, SelectionReader,
    on_selection_changed,
};
use linuxxy_core::clock::Clock;
use linuxxy_core::content::{Content, NewItem, SECRET_HINT};
use linuxxy_core::order::{PinTo, SortBy};
use linuxxy_core::rules::{
    CaptureSettings, IgnoreRegexps, Selection, SelectionEvent, SettingsEffect, SkipReason,
};
use linuxxy_core::store::{History, HistorySettings, StoreError, StoredContent, StoredItem};

#[derive(Clone)]
struct TestClock(Arc<AtomicI64>);

impl TestClock {
    fn new(now: i64) -> Self {
        Self(Arc::new(AtomicI64::new(now)))
    }

    fn set(&self, now: i64) {
        self.0.store(now, Ordering::Relaxed);
    }
}

impl Clock for TestClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::Relaxed)
    }
}

fn open(dir: &Path, clock: &TestClock) -> History {
    History::open(
        dir,
        clock.clone(),
        HistorySettings {
            history_size: 200,
            max_bytes: 1024 * 1_048_576,
            sort_by: SortBy::LastCopiedAt,
            pin_to: PinTo::Top,
        },
    )
    .unwrap()
}

fn settings() -> CaptureSettings {
    CaptureSettings {
        ignore_events: false,
        ignore_only_next_event: false,
        ignored_types: Vec::new(),
        enabled_types: vec![
            linuxxy_core::content::Group::Text,
            linuxxy_core::content::Group::Images,
            linuxxy_core::content::Group::Files,
        ],
        ignored_apps: Vec::new(),
        ignore_all_apps_except_listed: false,
        ignore_regexp: IgnoreRegexps::default(),
        show_special_symbols: true,
        image_label: "Image".to_string(),
    }
}

fn event(mime_types: &[&str]) -> SelectionEvent {
    SelectionEvent {
        serial: 7,
        selection: Selection::Clipboard,
        mime_types: mime_types.iter().map(|name| name.to_string()).collect(),
        app_id: "org.example.App".to_string(),
        wm_class: String::new(),
        from_linuxxy: false,
    }
}

struct MemoryReader {
    answers: Vec<(String, Result<Vec<u8>, ReadError>)>,
    calls: Vec<(u64, String)>,
}

impl MemoryReader {
    fn new() -> Self {
        Self {
            answers: Vec::new(),
            calls: Vec::new(),
        }
    }

    fn with(mut self, mime: &str, bytes: &[u8]) -> Self {
        self.answers.push((mime.to_string(), Ok(bytes.to_vec())));
        self
    }

    fn failing(mut self, mime: &str, cause: &str) -> Self {
        self.answers
            .push((mime.to_string(), Err(ReadError::Failed(cause.to_string()))));
        self
    }

    fn stale(mut self, mime: &str) -> Self {
        self.answers.push((mime.to_string(), Err(ReadError::Stale)));
        self
    }

    fn mimes(&self) -> Vec<&str> {
        self.calls.iter().map(|(_, mime)| mime.as_str()).collect()
    }
}

impl SelectionReader for MemoryReader {
    fn read(&mut self, serial: u64, mime: &str) -> Result<Vec<u8>, ReadError> {
        self.calls.push((serial, mime.to_string()));
        let at = self
            .answers
            .iter()
            .position(|(name, _)| name == mime)
            .unwrap_or_else(|| panic!("unexpected read of {mime}"));
        self.answers.remove(at).1
    }
}

fn rows(history: &History) -> Vec<StoredItem> {
    history.store().load_items(false).unwrap()
}

fn mime_types(history: &History) -> Vec<String> {
    rows(history)
        .into_iter()
        .flat_map(|item| item.contents.into_iter().map(|content| content.mime_type))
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

fn capture(
    history: &mut History,
    clock: &TestClock,
    settings: &CaptureSettings,
    event: &SelectionEvent,
    reader: &mut MemoryReader,
) -> (CaptureOutcome, Option<SettingsEffect>) {
    on_selection_changed(event, settings, reader, history, clock)
}

#[test]
fn primary_is_never_captured_and_never_consumes_ignore_next() {
    let temp = tempfile::tempdir().unwrap();
    let clock = TestClock::new(1_000);
    let mut history = open(&temp.path().join("linuxxy"), &clock);

    let mut settings = settings();
    settings.ignore_events = true;
    settings.ignore_only_next_event = true;
    let mut event = event(&["UTF8_STRING"]);
    event.selection = Selection::Primary;
    let mut reader = MemoryReader::new().with("UTF8_STRING", b"x");

    let (outcome, effect) = capture(&mut history, &clock, &settings, &event, &mut reader);
    assert!(matches!(
        outcome,
        CaptureOutcome::Skipped(SkipReason::NotClipboard)
    ));
    assert_eq!(effect, None);
    assert!(
        reader.calls.is_empty(),
        "the PRIMARY guard precedes every read"
    );
    assert!(rows(&history).is_empty());
}

#[test]
fn ignore_next_consumes_once_and_returns_the_clear_effect() {
    let temp = tempfile::tempdir().unwrap();
    let clock = TestClock::new(1_000);
    let mut history = open(&temp.path().join("linuxxy"), &clock);

    let mut ignore_next = settings();
    ignore_next.ignore_events = true;
    ignore_next.ignore_only_next_event = true;
    let mut reader = MemoryReader::new().with("UTF8_STRING", b"x");
    let (outcome, effect) = capture(
        &mut history,
        &clock,
        &ignore_next,
        &event(&["UTF8_STRING"]),
        &mut reader,
    );
    assert!(matches!(
        outcome,
        CaptureOutcome::Skipped(SkipReason::Paused)
    ));
    assert_eq!(effect, Some(SettingsEffect::ClearIgnoreFlags));
    assert!(reader.calls.is_empty());

    let mut paused = settings();
    paused.ignore_events = true;
    let mut reader = MemoryReader::new().with("UTF8_STRING", b"x");
    let (outcome, effect) = capture(
        &mut history,
        &clock,
        &paused,
        &event(&["UTF8_STRING"]),
        &mut reader,
    );
    assert!(matches!(
        outcome,
        CaptureOutcome::Skipped(SkipReason::Paused)
    ));
    assert_eq!(effect, None);
}

#[test]
fn the_secret_marker_drops_the_capture_before_any_read() {
    let temp = tempfile::tempdir().unwrap();
    let clock = TestClock::new(1_000);
    let mut history = open(&temp.path().join("linuxxy"), &clock);
    let settings = settings();

    let mut reader = MemoryReader::new().with("UTF8_STRING", b"secret");
    let (outcome, _) = capture(
        &mut history,
        &clock,
        &settings,
        &event(&[SECRET_HINT, "UTF8_STRING"]),
        &mut reader,
    );
    assert!(matches!(
        outcome,
        CaptureOutcome::Skipped(SkipReason::SecretMarker)
    ));
    assert!(
        reader.calls.is_empty(),
        "the marker is checked before any byte is read"
    );
    assert!(rows(&history).is_empty());

    let mut reader = MemoryReader::new().with("UTF8_STRING", b"hello");
    let (outcome, _) = capture(
        &mut history,
        &clock,
        &settings,
        &event(&["UTF8_STRING"]),
        &mut reader,
    );
    assert!(matches!(
        outcome,
        CaptureOutcome::Stored { merged: false, .. }
    ));
}

#[test]
fn ignored_type_app_and_all_except_listed_never_read() {
    let temp = tempfile::tempdir().unwrap();
    let clock = TestClock::new(1_000);
    let mut history = open(&temp.path().join("linuxxy"), &clock);

    let mut ignored_type = settings();
    ignored_type.ignored_types = vec!["UTF8_STRING".to_string()];
    let mut reader = MemoryReader::new().with("UTF8_STRING", b"x");
    let (outcome, _) = capture(
        &mut history,
        &clock,
        &ignored_type,
        &event(&["UTF8_STRING"]),
        &mut reader,
    );
    assert!(matches!(
        outcome,
        CaptureOutcome::Skipped(SkipReason::IgnoredType)
    ));
    assert!(reader.calls.is_empty());

    let mut ignored_app = settings();
    ignored_app.ignored_apps = vec!["org.example.App".to_string()];
    let mut reader = MemoryReader::new().with("UTF8_STRING", b"x");
    let (outcome, _) = capture(
        &mut history,
        &clock,
        &ignored_app,
        &event(&["UTF8_STRING"]),
        &mut reader,
    );
    assert!(matches!(
        outcome,
        CaptureOutcome::Skipped(SkipReason::IgnoredApp)
    ));
    assert!(reader.calls.is_empty());

    let mut except_listed = settings();
    except_listed.ignored_apps = vec!["listed.app".to_string()];
    except_listed.ignore_all_apps_except_listed = true;
    let mut reader = MemoryReader::new().with("UTF8_STRING", b"x");
    let (outcome, _) = capture(
        &mut history,
        &clock,
        &except_listed,
        &event(&["UTF8_STRING"]),
        &mut reader,
    );
    assert!(matches!(
        outcome,
        CaptureOutcome::Skipped(SkipReason::IgnoredApp)
    ));
    assert!(reader.calls.is_empty());
}

#[test]
fn an_unknown_app_is_recorded_without_one_and_the_filter_is_skipped() {
    let temp = tempfile::tempdir().unwrap();
    let clock = TestClock::new(1_000);
    let mut history = open(&temp.path().join("linuxxy"), &clock);

    let mut settings = settings();
    settings.ignored_apps = vec!["org.example.App".to_string()];
    let mut event = event(&["UTF8_STRING"]);
    event.app_id = String::new();
    event.wm_class = String::new();
    let mut reader = MemoryReader::new().with("UTF8_STRING", b"hello");

    let (outcome, _) = capture(&mut history, &clock, &settings, &event, &mut reader);
    assert!(matches!(outcome, CaptureOutcome::Stored { .. }));
    let rows = rows(&history);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].application, None);
}

#[test]
fn the_read_order_follows_choose_types() {
    let temp = tempfile::tempdir().unwrap();
    let clock = TestClock::new(1_000);
    let mut history = open(&temp.path().join("linuxxy"), &clock);
    let settings = settings();

    let mut reader = MemoryReader::new()
        .with("UTF8_STRING", b"plain")
        .with("text/html", b"<b>html</b>")
        .with("text/uri-list", b"file:///x")
        .with("image/png", &png(2, 2))
        .with("text/x-custom", b"custom");
    let offer = [
        "image/png",
        "text/x-custom",
        "text/uri-list",
        "text/html",
        "UTF8_STRING",
    ];
    let (outcome, _) = capture(&mut history, &clock, &settings, &event(&offer), &mut reader);
    assert!(matches!(outcome, CaptureOutcome::Stored { .. }));
    assert!(
        reader.calls.iter().all(|(serial, _)| *serial == 7),
        "every read carries the event's serial: {:?}",
        reader.calls
    );
    assert_eq!(
        reader.mimes(),
        vec![
            "UTF8_STRING",
            "text/html",
            "text/uri-list",
            "image/png",
            "text/x-custom"
        ]
    );
    assert_eq!(
        mime_types(&history),
        vec![
            "text/plain;charset=utf-8",
            "text/html",
            "text/uri-list",
            "image/png",
            "text/x-custom"
        ]
    );
}

#[test]
fn stale_on_a_later_type_aborts_and_stores_nothing() {
    let temp = tempfile::tempdir().unwrap();
    let clock = TestClock::new(1_000);
    let mut history = open(&temp.path().join("linuxxy"), &clock);
    let settings = settings();

    let mut reader = MemoryReader::new()
        .with("UTF8_STRING", b"plain")
        .stale("text/html")
        .with("text/uri-list", b"file:///x");
    let (outcome, effect) = capture(
        &mut history,
        &clock,
        &settings,
        &event(&["UTF8_STRING", "text/html", "text/uri-list"]),
        &mut reader,
    );
    assert!(matches!(outcome, CaptureOutcome::Aborted(_)));
    assert_eq!(effect, None);
    assert_eq!(
        reader.mimes(),
        vec!["UTF8_STRING", "text/html"],
        "nothing is read after Stale"
    );
    assert!(rows(&history).is_empty(), "partial contents are discarded");
}

#[test]
fn a_failed_type_is_skipped_and_the_rest_is_stored() {
    let temp = tempfile::tempdir().unwrap();
    let clock = TestClock::new(1_000);
    let mut history = open(&temp.path().join("linuxxy"), &clock);
    let settings = settings();

    let mut reader = MemoryReader::new()
        .with("UTF8_STRING", b"plain")
        .failing("text/html", "org.freedesktop.DBus.Error.Failed")
        .with("text/uri-list", b"file:///x")
        .with("text/x-custom", b"custom");
    let offer = ["UTF8_STRING", "text/html", "text/uri-list", "text/x-custom"];
    let (outcome, effect) = capture(&mut history, &clock, &settings, &event(&offer), &mut reader);
    assert!(matches!(outcome, CaptureOutcome::Stored { .. }));
    assert_eq!(effect, None);
    assert_eq!(reader.mimes(), offer, "the reads continue after a failure");
    assert_eq!(
        mime_types(&history),
        vec!["text/plain;charset=utf-8", "text/uri-list", "text/x-custom"]
    );
}

#[test]
fn the_pipeline_enforces_the_per_type_cap() {
    let temp = tempfile::tempdir().unwrap();
    let clock = TestClock::new(1_000);
    let mut history = open(&temp.path().join("linuxxy"), &clock);
    let settings = settings();

    let mut reader = MemoryReader::new()
        .with("UTF8_STRING", b"plain")
        .with("image/png", &vec![0u8; MAX_TYPE_BYTES + 1])
        .with("text/x-custom", b"custom");
    let (outcome, _) = capture(
        &mut history,
        &clock,
        &settings,
        &event(&["UTF8_STRING", "image/png", "text/x-custom"]),
        &mut reader,
    );
    assert!(matches!(outcome, CaptureOutcome::Stored { .. }));
    assert_eq!(
        mime_types(&history),
        vec!["text/plain;charset=utf-8", "text/x-custom"],
        "the reads continue after an over-cap type"
    );

    let mut reader = MemoryReader::new()
        .with("UTF8_STRING", b"plain")
        .with("image/png", &vec![0u8; MAX_TYPE_BYTES]);
    let (outcome, _) = capture(
        &mut history,
        &clock,
        &settings,
        &event(&["UTF8_STRING", "image/png"]),
        &mut reader,
    );
    assert!(matches!(outcome, CaptureOutcome::Stored { .. }));
    let stored = rows(&history);
    let last = stored.last().unwrap();
    assert_eq!(
        last.contents
            .iter()
            .map(|content| content.mime_type.as_str())
            .collect::<Vec<_>>(),
        vec!["text/plain;charset=utf-8", "image/png"]
    );
    assert_eq!(last.contents[1].size, MAX_TYPE_BYTES as i64);
}

#[test]
fn no_group_type_read_records_nothing() {
    let temp = tempfile::tempdir().unwrap();
    let clock = TestClock::new(1_000);
    let mut history = open(&temp.path().join("linuxxy"), &clock);
    let settings = settings();

    let mut reader = MemoryReader::new()
        .failing("UTF8_STRING", "gone")
        .with("chromium/x-source-url", b"https://example.com");
    let (outcome, _) = capture(
        &mut history,
        &clock,
        &settings,
        &event(&["UTF8_STRING", "chromium/x-source-url"]),
        &mut reader,
    );
    assert!(matches!(
        outcome,
        CaptureOutcome::Skipped(SkipReason::NoContent)
    ));
    assert!(rows(&history).is_empty());
}

#[test]
fn blank_text_is_dropped_unless_the_rich_text_has_text() {
    let temp = tempfile::tempdir().unwrap();
    let clock = TestClock::new(1_000);
    let mut history = open(&temp.path().join("linuxxy"), &clock);
    let settings = settings();

    let mut reader = MemoryReader::new()
        .with("UTF8_STRING", b"")
        .with("text/html", b"<b>hi</b>");
    let (outcome, _) = capture(
        &mut history,
        &clock,
        &settings,
        &event(&["UTF8_STRING", "text/html"]),
        &mut reader,
    );
    assert!(matches!(outcome, CaptureOutcome::Stored { .. }));

    let mut reader = MemoryReader::new().with("UTF8_STRING", b"  \n");
    let (outcome, _) = capture(
        &mut history,
        &clock,
        &settings,
        &event(&["UTF8_STRING"]),
        &mut reader,
    );
    assert!(matches!(
        outcome,
        CaptureOutcome::Skipped(SkipReason::Empty)
    ));
}

#[test]
fn ignore_regexps_drop_the_copy_and_an_invalid_pattern_does_not_stop_the_next() {
    let temp = tempfile::tempdir().unwrap();
    let clock = TestClock::new(1_000);
    let mut history = open(&temp.path().join("linuxxy"), &clock);

    let (regexps, report) = IgnoreRegexps::compile(&["secret".to_string()]);
    assert!(report.invalid.is_empty());
    let mut settings = settings();
    settings.ignore_regexp = regexps;
    let mut reader = MemoryReader::new().with("UTF8_STRING", b"my secret");
    let (outcome, _) = capture(
        &mut history,
        &clock,
        &settings,
        &event(&["UTF8_STRING"]),
        &mut reader,
    );
    assert!(matches!(
        outcome,
        CaptureOutcome::Skipped(SkipReason::IgnoredByRegexp)
    ));

    let (regexps, report) = IgnoreRegexps::compile(&["(".to_string(), "secret".to_string()]);
    assert_eq!(report.invalid.len(), 1);
    settings.ignore_regexp = regexps;
    let mut reader = MemoryReader::new().with("UTF8_STRING", b"my secret");
    let (outcome, _) = capture(
        &mut history,
        &clock,
        &settings,
        &event(&["UTF8_STRING"]),
        &mut reader,
    );
    assert!(matches!(
        outcome,
        CaptureOutcome::Skipped(SkipReason::IgnoredByRegexp)
    ));
}

#[test]
fn a_linuxxy_write_back_merges_through_the_same_pipeline() {
    let temp = tempfile::tempdir().unwrap();
    let clock = TestClock::new(1_000);
    let mut history = open(&temp.path().join("linuxxy"), &clock);
    let settings = settings();

    let mut first = event(&["UTF8_STRING"]);
    first.app_id = "a".to_string();
    let mut reader = MemoryReader::new().with("UTF8_STRING", b"hello");
    let (outcome, _) = capture(&mut history, &clock, &settings, &first, &mut reader);
    assert!(matches!(
        outcome,
        CaptureOutcome::Stored { merged: false, .. }
    ));

    clock.set(2_000);
    let mut write_back = event(&["UTF8_STRING", "application/x-linuxxy"]);
    write_back.app_id = "b".to_string();
    write_back.from_linuxxy = true;
    let mut reader = MemoryReader::new().with("UTF8_STRING", b"hello");
    let (outcome, _) = capture(&mut history, &clock, &settings, &write_back, &mut reader);
    assert!(matches!(
        outcome,
        CaptureOutcome::Stored { merged: true, .. }
    ));

    let rows = rows(&history);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].number_of_copies, 2);
    assert_eq!(rows[0].application.as_deref(), Some("a"));
    assert_eq!(rows[0].first_copied_at, 1_000);
    assert_eq!(rows[0].last_copied_at, 2_000);
}

#[test]
fn the_title_is_generated_from_the_captured_contents() {
    let temp = tempfile::tempdir().unwrap();
    let clock = TestClock::new(1_000);
    let mut history = open(&temp.path().join("linuxxy"), &clock);
    let base = settings();

    let mut reader = MemoryReader::new().with("UTF8_STRING", b"  hi\n");
    let (outcome, _) = capture(
        &mut history,
        &clock,
        &base,
        &event(&["UTF8_STRING"]),
        &mut reader,
    );
    assert!(matches!(outcome, CaptureOutcome::Stored { .. }));
    assert_eq!(rows(&history)[0].title, "\u{00B7}\u{00B7}hi\u{23CE}");

    let mut labelled = settings();
    labelled.image_label = "G\u{00F6}rsel".to_string();
    let mut reader = MemoryReader::new().with("image/png", &png(640, 480));
    let (outcome, _) = capture(
        &mut history,
        &clock,
        &labelled,
        &event(&["image/png"]),
        &mut reader,
    );
    assert!(matches!(outcome, CaptureOutcome::Stored { .. }));
    assert_eq!(
        rows(&history)[1].title,
        "G\u{00F6}rsel \u{00B7} 640\u{00D7}480"
    );
}

#[test]
fn a_write_error_pauses_the_capture_and_keeps_stored_rows() {
    let temp = tempfile::tempdir().unwrap();
    let clock = TestClock::new(1_000);
    let mut history = open(&temp.path().join("linuxxy"), &clock);
    let settings = settings();

    let mut reader = MemoryReader::new().with("UTF8_STRING", b"kept");
    let (outcome, _) = capture(
        &mut history,
        &clock,
        &settings,
        &event(&["UTF8_STRING"]),
        &mut reader,
    );
    assert!(matches!(outcome, CaptureOutcome::Stored { .. }));

    let page_count: i64 = history
        .store()
        .connection()
        .query_row("PRAGMA page_count", [], |row| row.get(0))
        .unwrap();
    history
        .store()
        .connection()
        .pragma_update(None, "max_page_count", page_count)
        .unwrap();

    let mut reader = MemoryReader::new().with("UTF8_STRING", &vec![b'x'; 20_000]);
    let (outcome, effect) = capture(
        &mut history,
        &clock,
        &settings,
        &event(&["UTF8_STRING"]),
        &mut reader,
    );
    assert!(matches!(
        outcome,
        CaptureOutcome::Paused(StoreError::Write { .. })
    ));
    assert_eq!(effect, None);

    let rows = rows(&history);
    assert_eq!(rows.len(), 1, "stored items are untouched");
    assert_eq!(
        history
            .store()
            .read_content(rows[0].id, "text/plain;charset=utf-8")
            .unwrap(),
        b"kept".to_vec()
    );
}

#[test]
fn debug_redacts_bytes_titles_and_hashes() {
    let canary = "SECRET-CANARY-1234";
    let content = Content {
        mime_type: "text/plain;charset=utf-8".to_string(),
        bytes: canary.as_bytes().to_vec(),
    };
    assert!(!format!("{content:?}").contains(canary));

    let new_item = NewItem {
        application: Some("org.example.App".to_string()),
        first_copied_at: 1,
        last_copied_at: 2,
        number_of_copies: 1,
        pin: None,
        title: canary.to_string(),
        title_is_alias: false,
        contents: vec![content],
    };
    assert!(!format!("{new_item:?}").contains(canary));

    let stored_content = StoredContent {
        mime_type: "text/plain;charset=utf-8".to_string(),
        hash: [0xAB; 32],
        size: canary.len() as i64,
        value: Some(canary.as_bytes().to_vec()),
    };
    let formatted = format!("{stored_content:?}");
    assert!(!formatted.contains(canary));
    assert!(
        !formatted.contains("171") && !formatted.to_lowercase().contains("abab"),
        "the hash is redacted: {formatted}"
    );

    let stored_item = StoredItem {
        id: 1,
        application: Some("org.example.App".to_string()),
        first_copied_at: 1,
        last_copied_at: 2,
        number_of_copies: 1,
        pin: None,
        title: canary.to_string(),
        title_is_alias: false,
        contents: vec![stored_content],
    };
    assert!(!format!("{stored_item:?}").contains(canary));
}

#[test]
fn the_pipeline_reads_at_most_32_types_per_copy() {
    let temp = tempfile::tempdir().unwrap();
    let clock = TestClock::new(1_000);
    let mut history = open(&temp.path().join("linuxxy"), &clock);
    let settings = settings();

    let mut offered = vec!["UTF8_STRING".to_string()];
    for i in 0..40 {
        offered.push(format!("custom/type-{i}"));
    }
    let offered_refs: Vec<&str> = offered.iter().map(String::as_str).collect();
    let event = event(&offered_refs);

    let mut reader = MemoryReader::new().with("UTF8_STRING", b"a");
    for i in 0..40 {
        reader = reader.with(&format!("custom/type-{i}"), b"b");
    }

    let (outcome, _) = capture(&mut history, &clock, &settings, &event, &mut reader);
    assert!(matches!(outcome, CaptureOutcome::Stored { .. }));

    assert_eq!(reader.calls.len(), MAX_CAPTURE_TYPES);
    assert_eq!(reader.calls[0].1, "UTF8_STRING");

    let items = rows(&history);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].contents.len(), MAX_CAPTURE_TYPES);
}

#[test]
fn the_pipeline_keeps_at_most_64_mib_per_copy() {
    let temp = tempfile::tempdir().unwrap();
    let clock = TestClock::new(1_000);
    let mut history = open(&temp.path().join("linuxxy"), &clock);
    let settings = settings();

    let offered = [
        "UTF8_STRING",
        "text/html",
        "text/uri-list",
        "image/png",
        "text/x-a",
        "text/x-b",
        "text/x-c",
        "text/x-d",
    ];
    let event = event(&offered);

    let max_bytes_chunk = vec![b'x'; MAX_TYPE_BYTES];
    let mut reader = MemoryReader::new()
        .with("UTF8_STRING", &max_bytes_chunk)
        .with("text/html", &max_bytes_chunk)
        .with("text/uri-list", &max_bytes_chunk)
        .with("image/png", &max_bytes_chunk)
        .with("text/x-a", &max_bytes_chunk)
        .with("text/x-b", &max_bytes_chunk)
        .with("text/x-c", &max_bytes_chunk)
        .with("text/x-d", b"y");

    let (outcome, _) = capture(&mut history, &clock, &settings, &event, &mut reader);
    assert!(matches!(outcome, CaptureOutcome::Stored { .. }));

    assert_eq!(
        reader.mimes(),
        vec![
            "UTF8_STRING",
            "text/html",
            "text/uri-list",
            "image/png",
            "text/x-a",
            "text/x-b",
            "text/x-c",
        ]
    );

    let items = rows(&history);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].contents.len(), 6);
    let stored_mimes: Vec<&str> = items[0]
        .contents
        .iter()
        .map(|c| c.mime_type.as_str())
        .collect();
    assert_eq!(
        stored_mimes,
        vec![
            "text/plain;charset=utf-8",
            "text/html",
            "text/uri-list",
            "image/png",
            "text/x-a",
            "text/x-b",
        ]
    );
}

#[derive(Clone, Default)]
struct Buffer(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Buffer {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Buffer {
    type Writer = Buffer;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

#[test]
fn the_log_output_never_carries_the_canary() {
    let canary = "SECRET-CANARY-1234";
    let temp = tempfile::tempdir().unwrap();
    let clock = TestClock::new(1_000);
    let mut history = open(&temp.path().join("linuxxy"), &clock);
    let settings = settings();
    // other tests log through the same global subscriber; this serial marks this test's events
    let own_event = |offer: &[&str]| SelectionEvent {
        serial: 4242,
        ..event(offer)
    };

    let buffer = Buffer::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing_subscriber::filter::LevelFilter::TRACE)
        .with_writer(buffer.clone())
        .with_ansi(false)
        .finish();
    tracing::subscriber::set_global_default(subscriber)
        .expect("no other test in this binary sets a global subscriber");
    // a callsite another (parallel) test already evaluated with no subscriber is cached as
    // "never", and only a rebuild against the global default clears that cache
    tracing::callsite::rebuild_interest_cache();

    // a successful capture of the canary
    let mut reader = MemoryReader::new().with("UTF8_STRING", canary.as_bytes());
    let (outcome, _) = capture(
        &mut history,
        &clock,
        &settings,
        &own_event(&["UTF8_STRING"]),
        &mut reader,
    );
    assert!(matches!(outcome, CaptureOutcome::Stored { .. }));

    // a failed read beside the canary being read and stored
    let mut reader = MemoryReader::new()
        .with("UTF8_STRING", canary.as_bytes())
        .failing("text/html", "org.freedesktop.DBus.Error.Failed");
    let (outcome, _) = capture(
        &mut history,
        &clock,
        &settings,
        &own_event(&["UTF8_STRING", "text/html"]),
        &mut reader,
    );
    assert!(matches!(outcome, CaptureOutcome::Stored { .. }));

    // an Empty skip whose bytes carry the canary
    let mut reader = MemoryReader::new()
        .with("UTF8_STRING", b" ")
        .with("text/html", format!("<script>{canary}</script>").as_bytes());
    let (outcome, _) = capture(
        &mut history,
        &clock,
        &settings,
        &own_event(&["UTF8_STRING", "text/html"]),
        &mut reader,
    );
    assert!(matches!(
        outcome,
        CaptureOutcome::Skipped(SkipReason::Empty)
    ));

    let output = String::from_utf8(buffer.0.lock().unwrap().clone()).unwrap();
    assert!(
        output.contains("serial=4242") && output.contains("read failed"),
        "the subscriber saw this test's events: {output}"
    );
    assert!(!output.contains(canary), "log output: {output}");
}
