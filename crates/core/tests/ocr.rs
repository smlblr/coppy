//! OCR store behaviour (TASK-3.1.4): the queue, the alias guard, the v1 → v2 migration and the
//! real Tesseract round trip. Runs under the private bus like every core test (no bus is used).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;

use coppy_core::clock::SystemClock;
use coppy_core::content::{Content, NewItem};
use coppy_core::order::{PinTo, SortBy};
use coppy_core::store::{Edit, History, HistorySettings};

fn settings() -> HistorySettings {
    HistorySettings {
        history_size: 200,
        max_bytes: 1024 * 1_048_576,
        sort_by: SortBy::LastCopiedAt,
        pin_to: PinTo::Top,
    }
}

fn image_item(bytes: Vec<u8>) -> NewItem {
    NewItem {
        application: None,
        first_copied_at: 1,
        last_copied_at: 1,
        number_of_copies: 1,
        pin: None,
        title: "Image".to_string(),
        title_is_alias: false,
        contents: vec![Content {
            mime_type: "image/png".to_string(),
            bytes,
        }],
    }
}

fn text_item(text: &str) -> NewItem {
    NewItem {
        application: None,
        first_copied_at: 1,
        last_copied_at: 1,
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

fn jpeg_item(bytes: &[u8]) -> NewItem {
    NewItem {
        contents: vec![Content {
            mime_type: "image/jpeg".to_string(),
            bytes: bytes.to_vec(),
        }],
        title: "jpeg".to_string(),
        ..image_item(Vec::new())
    }
}

fn ocr_state(history: &History, id: i64) -> i64 {
    history
        .store()
        .connection()
        .query_row("SELECT ocr_state FROM items WHERE id = ?1", [id], |row| {
            row.get(0)
        })
        .unwrap()
}

#[test]
fn a_populated_v1_store_migrates_to_v2_and_an_already_v2_store_is_unchanged() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("coppy");
    // A real v1 store first: the migration must run on data, not on an empty file.
    {
        let mut history = History::open(&dir, SystemClock, settings()).unwrap();
        history.add(text_item("text")).unwrap();
        history.add(image_item(b"not-a-real-png".to_vec())).unwrap();
        let aliased = history.add(image_item(b"alias".to_vec())).unwrap();
        history
            .edit(
                aliased.id,
                Edit {
                    alias: Some("mine".to_string()),
                    ..Default::default()
                },
                false,
                "Image",
            )
            .unwrap();
        let pinned = history.add(image_item(b"pinned".to_vec())).unwrap();
        history
            .pin(pinned.id, &mut coppy_core::order::random_pick())
            .unwrap();
        history.add(jpeg_item(b"jpeg-only")).unwrap();
        // A v1 store has no `ocr_state`: drop back to v1 so the migration runs on these rows.
        let connection = history.store().connection();
        connection
            .execute_batch("ALTER TABLE items DROP COLUMN ocr_state; PRAGMA user_version = 1;")
            .unwrap();
    }
    // Reopen through the migration: images wait (0), everything else is done (2).
    let history = History::open(&dir, SystemClock, settings()).unwrap();
    let states: Vec<(String, i64)> = {
        let mut statement = history
            .store()
            .connection()
            .prepare("SELECT title, ocr_state FROM items ORDER BY id")
            .unwrap();
        let rows = statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap();
        rows.map(|row| row.unwrap()).collect()
    };
    assert!(states.contains(&("text".to_string(), 2)));
    assert!(
        states.contains(&("jpeg".to_string(), 2)),
        "a JPEG-only item is never queued, so it must not wait: {states:?}"
    );
    assert_eq!(states.iter().filter(|(_, state)| *state == 0).count(), 3);
    assert_eq!(states.iter().filter(|(_, state)| *state == 2).count(), 2);

    // Reopening the migrated store is a no-op; it is at the latest version (v3 since TASK-2.1.3-R1).
    drop(history);
    let history = History::open(&dir, SystemClock, settings()).unwrap();
    assert_eq!(
        history
            .store()
            .connection()
            .query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))
            .unwrap(),
        3
    );
    assert_eq!(history.store().load_items(false).unwrap().len(), 5);
}

#[test]
fn inserts_and_merges_carry_the_ocr_state() {
    let temp = tempfile::tempdir().unwrap();
    let mut history = History::open(temp.path(), SystemClock, settings()).unwrap();
    let text = history.add(text_item("plain")).unwrap();
    assert_eq!(
        ocr_state(&history, text.id),
        2,
        "a text item has nothing to recognise"
    );
    let jpeg = history.add(jpeg_item(b"jpeg-bytes")).unwrap();
    assert_eq!(
        ocr_state(&history, jpeg.id),
        2,
        "only image/png is ever queued"
    );
    let image = history.add(image_item(b"png-bytes".to_vec())).unwrap();
    assert_eq!(ocr_state(&history, image.id), 0, "an image waits");

    // Recognise it, then recopy the same bytes: the merge keeps the title and state `1`.
    assert!(
        history
            .set_ocr_title(image.id, Some("recognised".into()))
            .unwrap()
    );
    let merged = history.add(image_item(b"png-bytes".to_vec())).unwrap();
    assert!(merged.merged);
    assert_eq!(ocr_state(&history, merged.id), 1);
    assert_eq!(
        history
            .store()
            .load_item(merged.id, false)
            .unwrap()
            .unwrap()
            .title,
        "recognised"
    );
}

#[test]
fn the_queue_skips_aliases_and_the_alias_guard_keeps_the_title() {
    let temp = tempfile::tempdir().unwrap();
    let mut history = History::open(temp.path(), SystemClock, settings()).unwrap();
    history.add(text_item("plain")).unwrap();
    let first = history.add(image_item(b"first-png".to_vec())).unwrap();
    let aliased = history.add(image_item(b"aliased-png".to_vec())).unwrap();
    // The editor refuses an alias on an image (Reason::ImageAlias) — the OCR guard still has to
    // hold for a row that carries one, so the column is set directly here.
    history
        .store()
        .connection()
        .execute(
            "UPDATE items SET title = 'my alias', title_is_alias = 1 WHERE id = ?1",
            [aliased.id],
        )
        .unwrap();
    let third = history.add(image_item(b"third-png".to_vec())).unwrap();

    let queue = history.store().ocr_queue(10).unwrap();
    let ids: Vec<i64> = queue.iter().map(|(id, _)| *id).collect();
    assert_eq!(ids, vec![first.id, third.id], "aliases are never queued");
    assert_eq!(queue[0].1.len(), 32, "the hash comes with the id");

    // The alias guard lives in the UPDATE: a title set meanwhile survives, state closes as 2.
    assert!(
        history
            .set_ocr_title(aliased.id, Some("late".into()))
            .unwrap()
    );
    let item = history
        .store()
        .load_item(aliased.id, false)
        .unwrap()
        .unwrap();
    assert_eq!(item.title, "my alias");
    assert_eq!(ocr_state(&history, aliased.id), 2);

    // None closes a row as 2 with its fallback title kept; a missing id answers false.
    assert!(history.set_ocr_title(first.id, None).unwrap());
    assert_eq!(ocr_state(&history, first.id), 2);
    assert!(!history.set_ocr_title(9_999, Some("gone".into())).unwrap());
}

fn find_on_path(name: &str) -> Option<std::path::PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
}

/// The worker's loop, step by step, on one fixture: queue → read by hash → command → clean →
/// `set_ocr_title`. Returns the stored title; `None` when Tesseract is missing (MS-02).
fn recognise_through_the_worker_steps(fixture: &str, installed: &[&str]) -> Option<String> {
    let tesseract = find_on_path("tesseract")?;
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/ocr")
        .join(fixture);
    let png = std::fs::read(&fixture).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let mut history = History::open(temp.path(), SystemClock, settings()).unwrap();
    let item = history.add(image_item(png)).unwrap();

    let queue = history.store().ocr_queue(8).unwrap();
    let (id, hash) = queue.first().copied().expect("the image waits");
    assert_eq!(id, item.id);
    let bytes = history
        .store()
        .read_content_by_hash(&hash, "image/png")
        .unwrap();
    let installed: Vec<String> = installed.iter().map(|code| (*code).to_string()).collect();
    let langs = coppy_core::ocr::languages(&installed);
    let tool = |name: &str| find_on_path(name).unwrap_or_else(|| panic!("{name} is not on PATH"));
    let words = coppy_core::ocr::command(
        &coppy_core::ocr::ToolPaths {
            prlimit: &tool("prlimit"),
            nice: &tool("nice"),
            ionice: &tool("ionice"),
            tesseract: &tesseract,
        },
        &langs,
    );
    let output = std::process::Command::new(&words[0])
        .args(&words[1..])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .and_then(|mut child| {
            use std::io::Write;
            child.stdin.take().unwrap().write_all(&bytes).unwrap();
            child.wait_with_output()
        })
        .unwrap();
    let title = coppy_core::ocr::clean(&output.stdout).expect("recognised text");
    assert!(history.set_ocr_title(id, Some(title)).unwrap());
    assert_eq!(ocr_state(&history, id), 1);
    Some(history.store().load_item(id, false).unwrap().unwrap().title)
}

#[test]
fn the_real_tesseract_reads_the_fixture_through_the_worker_steps() {
    let Some(title) = recognise_through_the_worker_steps("coppy-42.png", &["eng"]) else {
        eprintln!("skipped: tesseract is not on PATH (MS-02)");
        return;
    };
    assert!(title.contains("COPPY OCR 42"), "title was {title:?}");
}

#[test]
fn an_installed_turkish_pack_reads_turkish_letters() {
    let installed = find_on_path("tesseract").map(|tesseract| {
        let output = std::process::Command::new(tesseract)
            .arg("--list-langs")
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout).into_owned()
    });
    if !installed.is_some_and(|langs| langs.lines().any(|line| line.trim() == "tur")) {
        eprintln!("skipped: tesseract-ocr-tur is not installed (MS-02)");
        return;
    }
    let title =
        recognise_through_the_worker_steps("coppy-tr-42.png", &["eng", "osd", "tur"]).unwrap();
    assert_eq!(title, "Çağrı ışığı gördü, İğneada şüphe 42");
}

#[test]
fn an_over_budget_image_is_skipped_by_its_ihdr() {
    // 6,000 × 5,000 = 30 MP: png_dimensions reads IHDR only, so a forged header is enough.
    let mut png = Vec::new();
    png.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
    png.extend_from_slice(&13u32.to_be_bytes());
    png.extend_from_slice(b"IHDR");
    png.extend_from_slice(&6_000u32.to_be_bytes());
    png.extend_from_slice(&5_000u32.to_be_bytes());
    png.extend_from_slice(&[8, 2, 0, 0, 0]);
    let (width, height) = coppy_core::ocr::png_dimensions(&png).expect("IHDR");
    assert!(u64::from(width) * u64::from(height) > coppy_core::ocr::MAX_PIXELS);
}

#[test]
fn summaries_offer_copy_text_only_for_a_recognised_image() {
    let temp = tempfile::tempdir().unwrap();
    let mut history = History::open(temp.path(), SystemClock, settings()).unwrap();
    let text = history.add(text_item("plain")).unwrap();
    let waiting = history.add(image_item(b"waiting".to_vec())).unwrap();
    let recognised = history.add(image_item(b"recognised".to_vec())).unwrap();
    let failed = history.add(image_item(b"failed".to_vec())).unwrap();
    assert!(
        history
            .set_ocr_title(recognised.id, Some("words".into()))
            .unwrap()
    );
    assert!(history.set_ocr_title(failed.id, None).unwrap());
    let ocr_text = |id: i64| {
        history
            .summaries()
            .unwrap()
            .into_iter()
            .find(|summary| summary.id == id)
            .unwrap()
            .ocr_text
    };
    assert!(ocr_text(recognised.id));
    assert!(!ocr_text(waiting.id));
    assert!(!ocr_text(failed.id));
    assert!(!ocr_text(text.id));
}
