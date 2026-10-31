//! The OCR worker against a real store worker and a fake Tesseract (TASK-3.1.4-R1): the command
//! is the production `prlimit`/`nice`/`ionice` wrapper, only the binary it ends in is a script.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashSet;
use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use coppy_core::clock::SystemClock;
use coppy_core::content::{Content, NewItem};
use coppy_core::order::{PinTo, SortBy};
use coppy_core::store::{History, HistorySettings, Store};
use coppy_desktop::store_worker::{StoreWorkerHandle, start_store_worker};

use super::*;

fn settings() -> HistorySettings {
    HistorySettings {
        history_size: 200,
        max_bytes: 1024 * 1_048_576,
        sort_by: SortBy::LastCopiedAt,
        pin_to: PinTo::Top,
    }
}

/// A PNG signature and IHDR — all `png_dimensions` reads; the fake never decodes it.
fn png_header(width: u32, height: u32, tag: u32) -> Vec<u8> {
    let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    png.extend_from_slice(&13u32.to_be_bytes());
    png.extend_from_slice(b"IHDR");
    png.extend_from_slice(&width.to_be_bytes());
    png.extend_from_slice(&height.to_be_bytes());
    png.extend_from_slice(&[8, 2, 0, 0, 0]);
    // Distinct bytes per item, or the store merges them into one row.
    png.extend_from_slice(&tag.to_be_bytes());
    png
}

struct Fixture {
    _temp: tempfile::TempDir,
    data_dir: PathBuf,
    bin_dir: PathBuf,
    marker: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let data_dir = temp.path().join("coppy");
        let bin_dir = temp.path().join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        let marker = temp.path().join("ran");
        Self {
            _temp: temp,
            data_dir,
            bin_dir,
            marker,
        }
    }

    /// Seeds images (one `image/png` content each) before the worker opens the store.
    fn seed(&self, images: &[Vec<u8>]) -> Vec<i64> {
        let mut history = History::open(&self.data_dir, SystemClock, settings()).unwrap();
        images
            .iter()
            .map(|bytes| {
                history
                    .add(NewItem {
                        application: None,
                        first_copied_at: 1,
                        last_copied_at: 1,
                        number_of_copies: 1,
                        pin: None,
                        title: "Image".to_string(),
                        title_is_alias: false,
                        contents: vec![Content {
                            mime_type: "image/png".to_string(),
                            bytes: bytes.clone(),
                        }],
                    })
                    .unwrap()
                    .id
            })
            .collect()
    }

    /// A fake `tesseract` whose recognition step is `body`; it answers `--list-langs` itself.
    fn fake(&self, body: &str) {
        let script = format!(
            "#!/bin/sh\ncase \"$1\" in --list-langs) echo eng; exit 0;; esac\necho $$ > '{}'\n{body}\n",
            self.marker.display()
        );
        let path = self.bin_dir.join("tesseract");
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn state(&self, id: i64) -> (i64, String) {
        let store = Store::open_in_shared(&self.data_dir).unwrap();
        store
            .connection()
            .query_row(
                "SELECT ocr_state, title FROM items WHERE id = ?1",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap()
    }
}

/// The engine the app uses, with the `PATH` it searches held by the test.
fn engine(path: Arc<Mutex<OsString>>) -> Engine {
    Engine {
        lookup: Box::new(move || Tools::resolve(&path.lock().unwrap())),
        command: resolved_command,
    }
}

/// The fake's directory supplies `tesseract`; the wrappers come from `/usr/bin` unchanged.
fn path_of(dir: &Path) -> Arc<Mutex<OsString>> {
    Arc::new(Mutex::new(OsString::from(format!(
        "{}:/usr/bin",
        dir.display()
    ))))
}

fn worker(fixture: &Fixture) -> StoreWorkerHandle {
    start_store_worker(fixture.data_dir.clone(), settings())
        .unwrap()
        .0
}

fn drain_once(fixture: &Fixture, engine: &Engine) {
    let worker = worker(fixture);
    let mut refused = HashSet::new();
    drain(&worker, &worker, engine, &mut None, &mut refused);
}

#[test]
fn a_forged_over_budget_header_never_reaches_tesseract() {
    let fixture = Fixture::new();
    let ids = fixture.seed(&[png_header(6_000, 5_000, 1)]);
    fixture.fake("cat > /dev/null; echo FAKE TEXT");
    drain_once(&fixture, &engine(path_of(&fixture.bin_dir)));
    assert_eq!(fixture.state(ids[0]).0, 2);
    assert!(!fixture.marker.exists(), "Tesseract ran on a 30 MP header");
}

#[test]
fn a_payload_without_a_png_header_fails_closed() {
    let fixture = Fixture::new();
    // A PNM header claiming 20000×20000 — what Leptonica would sniff and allocate for.
    let ids = fixture.seed(&[b"P5\n20000 20000\n255\n".to_vec()]);
    fixture.fake("cat > /dev/null; echo FAKE TEXT");
    drain_once(&fixture, &engine(path_of(&fixture.bin_dir)));
    assert_eq!(fixture.state(ids[0]).0, 2);
    assert!(
        !fixture.marker.exists(),
        "Tesseract ran on a non-PNG payload"
    );
}

#[test]
fn a_readable_png_is_recognised_through_the_wrapper() {
    let fixture = Fixture::new();
    let ids = fixture.seed(&[png_header(10, 10, 1)]);
    fixture.fake("cat > /dev/null; echo FAKE TEXT");
    drain_once(&fixture, &engine(path_of(&fixture.bin_dir)));
    assert_eq!(fixture.state(ids[0]), (1, "FAKE TEXT".to_string()));
}

#[test]
fn a_hung_tesseract_is_killed_through_its_handle() {
    let fixture = Fixture::new();
    let ids = fixture.seed(&[png_header(10, 10, 1)]);
    fixture.fake("exec sleep 15");
    let started = std::time::Instant::now();
    drain_once(&fixture, &engine(path_of(&fixture.bin_dir)));
    assert!(
        started.elapsed() < Duration::from_secs(14),
        "the watchdog did not end the run"
    );
    assert_eq!(fixture.state(ids[0]).0, 2);
    let pid = std::fs::read_to_string(&fixture.marker).unwrap();
    let alive = std::process::Command::new("/bin/kill")
        .args(["-0", pid.trim()])
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(
        !alive.success(),
        "the fake's PID {} still exists",
        pid.trim()
    );
}

#[test]
fn tesseract_installed_later_is_found_without_a_restart() {
    let fixture = Fixture::new();
    let ids = fixture.seed(&[png_header(10, 10, 1), png_header(10, 10, 2)]);
    fixture.fake("cat > /dev/null; echo FAKE TEXT");
    let path = Arc::new(Mutex::new(OsString::from("/nonexistent")));
    let engine = engine(path.clone());
    let worker = worker(&fixture);
    let mut installed = None;
    let mut refused = HashSet::new();
    drain(&worker, &worker, &engine, &mut installed, &mut refused);
    assert_eq!(
        fixture.state(ids[0]).0,
        0,
        "no Tesseract: the image keeps waiting"
    );
    assert_eq!(fixture.state(ids[1]).0, 0);

    *path.lock().unwrap() = OsString::from(format!("{}:/usr/bin", fixture.bin_dir.display()));
    drain(&worker, &worker, &engine, &mut installed, &mut refused);
    assert_eq!(fixture.state(ids[0]).0, 1);
    assert_eq!(fixture.state(ids[1]).0, 1);
}

/// TASK-3.1.4-R2: a store that refuses the title write must not make the next wake run
/// Tesseract on the same row again.
#[test]
fn a_refusing_store_skips_the_row_on_later_wakes() {
    struct RefusingStore;
    impl OcrTitleStore for RefusingStore {
        fn set_ocr_title(&self, _id: i64, _text: Option<String>) -> Result<bool, StoreError> {
            Err(StoreError::NoDataDir)
        }
    }

    let fixture = Fixture::new();
    let ids = fixture.seed(&[png_header(10, 10, 1)]);
    let runs_path = fixture._temp.path().join("runs");
    fixture.fake(&format!(
        "cat > /dev/null; echo run >> '{}'",
        runs_path.display()
    ));
    let worker = worker(&fixture);
    let mut installed = None;
    let mut refused = HashSet::new();
    for _ in 0..2 {
        drain(
            &worker,
            &RefusingStore,
            &engine(path_of(&fixture.bin_dir)),
            &mut installed,
            &mut refused,
        );
    }
    let runs = std::fs::read_to_string(&runs_path)
        .unwrap()
        .lines()
        .filter(|line| *line == "run")
        .count();
    assert_eq!(runs, 1, "the refused row ran Tesseract again");
    assert!(refused.contains(&ids[0]), "the refused id was not skipped");
    assert_eq!(fixture.state(ids[0]).0, 0, "the row did not stay waiting");
}

/// TASK-3.1.4-R2: every wrapper is resolved from absolute `PATH` entries only, so fakes in the
/// working directory (the empty entry) can never receive a clipboard image.
#[test]
fn the_command_uses_every_resolved_tool_path() {
    let tools = Tools {
        tesseract: PathBuf::from("/fake/tesseract"),
        prlimit: PathBuf::from("/fake/prlimit"),
        nice: PathBuf::from("/fake/nice"),
        ionice: PathBuf::from("/fake/ionice"),
    };
    let words = resolved_command(&tools, "eng");
    assert_eq!(words[0], "/fake/prlimit");
    assert_eq!(words[3], "/fake/nice");
    assert_eq!(words[6], "/fake/ionice");
    assert_eq!(words[8], "/fake/tesseract");
}

#[test]
fn wrapper_tools_resolve_only_absolute_path_entries() {
    let fixture = Fixture::new();
    let marker = fixture.marker.clone();
    for name in ["prlimit", "nice", "ionice", "tesseract"] {
        let path = fixture.bin_dir.join(name);
        std::fs::write(
            &path,
            format!("#!/bin/sh\necho {name} >> '{}'\nexit 1\n", marker.display()),
        )
        .unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let tools = Tools::resolve(OsStr::new(":/usr/bin")).unwrap();
    for path in [&tools.prlimit, &tools.nice, &tools.ionice, &tools.tesseract] {
        assert!(
            path.is_absolute(),
            "{path:?} came from a relative PATH entry"
        );
        assert!(
            !path.starts_with(&fixture.bin_dir),
            "{path:?} came from the working-directory entry"
        );
    }
    assert!(!marker.exists(), "a fake wrapper ran");
}

#[test]
fn a_full_batch_of_unreadable_rows_closes_and_returns() {
    let fixture = Fixture::new();
    // Over the inline limit, so each lives in a blob that is then removed.
    let images: Vec<Vec<u8>> = (0..64u32)
        .map(|tag| {
            let mut png = png_header(10, 10, tag);
            png.resize(300 * 1024, 0);
            png
        })
        .collect();
    let ids = fixture.seed(&images);
    std::fs::remove_dir_all(fixture.data_dir.join("blobs")).unwrap();
    fixture.fake("cat > /dev/null; echo FAKE TEXT");
    drain_once(&fixture, &engine(path_of(&fixture.bin_dir)));
    for id in ids {
        assert_eq!(fixture.state(id).0, 2, "row {id} was left waiting");
    }
    assert!(!fixture.marker.exists());
}

#[test]
fn the_memory_cap_fails_a_run_that_allocates_two_gib() {
    let fixture = Fixture::new();
    let ids = fixture.seed(&[png_header(10, 10, 1)]);
    // Uncapped, this prints and the row would become state 1 with that title.
    fixture.fake(
        "cat > /dev/null; exec /usr/bin/python3 -c 'b = bytearray(2 * 1024 ** 3); print(\"ALLOCATED\")'",
    );
    drain_once(&fixture, &engine(path_of(&fixture.bin_dir)));
    assert_eq!(fixture.state(ids[0]).0, 2);
}

#[test]
fn path_lookup_skips_empty_and_relative_entries() {
    // The test's working directory is the crate root, which holds Cargo.toml.
    assert!(Path::new("Cargo.toml").is_file());
    assert_eq!(find_on_path(OsStr::new(":.:crates"), "Cargo.toml"), None);
    let here = std::env::current_dir().unwrap();
    assert_eq!(
        find_on_path(here.as_os_str(), "Cargo.toml"),
        Some(here.join("Cargo.toml"))
    );
}

#[test]
fn the_version_is_the_second_word_of_the_first_line() {
    use crate::ocr_worker::parse_version;
    assert_eq!(
        parse_version("tesseract 5.5.0\n leptonica-1.86.0\n"),
        Some("5.5.0".to_string())
    );
    assert_eq!(parse_version("tesseract v4.1.1"), Some("4.1.1".to_string()));
    assert_eq!(parse_version("not a tesseract"), None);
    assert_eq!(parse_version(""), None);
}

#[test]
fn without_the_tools_on_the_path_recognition_is_off() {
    use crate::ocr_worker::{OcrStatus, status};
    assert_eq!(status(std::ffi::OsStr::new("/nonexistent")), OcrStatus::Off);
}

/// A directory holding the three wrappers as empty scripts and `tesseract` as `body`.
fn status_dir(body: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (name, script) in [
        ("prlimit", "#!/bin/sh\n"),
        ("nice", "#!/bin/sh\n"),
        ("ionice", "#!/bin/sh\n"),
        ("tesseract", body),
    ] {
        let path = dir.path().join(name);
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    dir
}

#[test]
fn status_reports_the_version_and_languages_without_osd() {
    use crate::ocr_worker::{OcrStatus, status};
    let dir = status_dir(
        "#!/bin/sh\ncase \"$1\" in\n  --version) echo 'tesseract 5.5.0' >&2 ;;\n  --list-langs) printf 'List of available languages in \"/x\" (3):\\neng\\nosd\\ntur\\n' ;;\nesac\n",
    );
    assert_eq!(
        status(dir.path().as_os_str()),
        OcrStatus::On {
            version: "5.5.0".to_string(),
            languages: vec!["eng".to_string(), "tur".to_string()],
        }
    );
}

#[test]
fn status_is_off_for_output_that_is_not_a_tesseract_version() {
    use crate::ocr_worker::{OcrStatus, status};
    let dir = status_dir("#!/bin/sh\necho 'something else'\n");
    assert_eq!(status(dir.path().as_os_str()), OcrStatus::Off);
}

#[test]
fn status_gives_up_on_a_tesseract_that_never_answers() {
    use crate::ocr_worker::{OcrStatus, status_within};
    let dir = status_dir("#!/bin/sh\nexec sleep 30\n");
    let started = std::time::Instant::now();
    assert_eq!(
        status_within(
            dir.path().as_os_str(),
            std::time::Duration::from_millis(200)
        ),
        OcrStatus::Off
    );
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
}

#[test]
fn a_tesseract_that_prints_without_end_costs_a_skipped_row() {
    let fixture = Fixture::new();
    let ids = fixture.seed(&[png_header(10, 10, 1)]);
    fixture.fake("yes OCR | head -c 8388608");
    drain_once(&fixture, &engine(path_of(&fixture.bin_dir)));
    assert_eq!(fixture.state(ids[0]).0, 2);
}

#[test]
fn the_language_list_is_capped_and_gives_up_on_a_tesseract_that_never_answers() {
    use crate::ocr_worker::list_langs_within;
    let flood = status_dir("#!/bin/sh\nyes eng | head -c 8388608\n");
    let langs = list_langs_within(
        &flood.path().join("tesseract"),
        std::time::Duration::from_secs(3),
    );
    assert!(
        !langs.is_empty() && langs.len() <= 64 * 1024 / 4,
        "{} entries",
        langs.len()
    );

    let hung = status_dir("#!/bin/sh\nexec sleep 30\n");
    let started = std::time::Instant::now();
    let langs = list_langs_within(
        &hung.path().join("tesseract"),
        std::time::Duration::from_millis(200),
    );
    assert!(langs.is_empty());
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
}

#[test]
fn a_tesseract_that_exits_cleanly_at_the_output_cap_costs_a_skipped_row() {
    let fixture = Fixture::new();
    let ids = fixture.seed(&[png_header(10, 10, 1)]);
    fixture.fake("yes OCR | head -c 1048576");
    drain_once(&fixture, &engine(path_of(&fixture.bin_dir)));
    assert_eq!(fixture.state(ids[0]).0, 2);
}

#[test]
fn a_grandchild_holding_the_pipes_does_not_pin_the_status_check() {
    use crate::ocr_worker::{OcrStatus, status_within};
    let dir = status_dir("#!/bin/sh\nsleep 20 &\nexec sleep 20\n");
    let started = std::time::Instant::now();
    assert_eq!(
        status_within(
            dir.path().as_os_str(),
            std::time::Duration::from_millis(200)
        ),
        OcrStatus::Off
    );
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
}

#[test]
fn a_grandchild_holding_the_pipes_does_not_pin_a_recognition_run() {
    let fixture = Fixture::new();
    let ids = fixture.seed(&[png_header(10, 10, 1)]);
    fixture.fake("sleep 30 &\nexec sleep 30");
    let started = std::time::Instant::now();
    drain_once(&fixture, &engine(path_of(&fixture.bin_dir)));
    assert!(
        started.elapsed() < Duration::from_secs(14),
        "the collector outlived its child"
    );
    assert_eq!(fixture.state(ids[0]).0, 2);
}
