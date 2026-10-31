//! The `coppy-ocr` thread (TASK-3.1.4; PROJECT-PLAN §5.3-A): blocks on a channel — idle it holds
//! no timer — wakes when an image is stored (or at start-up), and answers through the store
//! worker (ADR-010: the worker never writes).

use std::collections::HashSet;
use std::ffi::OsStr;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use async_channel::Receiver;
use coppy_core::ocr::{self, MAX_PIXELS, TIMEOUT};
use coppy_core::store::StoreError;
use coppy_desktop::store_worker::StoreWorkerHandle;
use tracing::{info, warn};

/// Rows per `ocr_queue` read.
const BATCH: usize = 64;

/// How often a running Tesseract is checked against its deadline; no timer runs between runs.
const POLL: Duration = Duration::from_millis(20);

/// Every tool the OCR run needs, resolved once per wake to absolute paths (TASK-3.1.4-R2).
pub struct Tools {
    pub tesseract: PathBuf,
    pub prlimit: PathBuf,
    pub nice: PathBuf,
    pub ionice: PathBuf,
}

impl Tools {
    /// All four through [`find_on_path`]: a missing wrapper means no run and no state change.
    pub fn resolve(path: &OsStr) -> Option<Self> {
        Some(Self {
            tesseract: find_on_path(path, "tesseract")?,
            prlimit: find_on_path(path, "prlimit")?,
            nice: find_on_path(path, "nice")?,
            ionice: find_on_path(path, "ionice")?,
        })
    }
}

/// How the worker finds and runs Tesseract — parameters so tests drive it with fakes
/// (TASK-3.1.4-R1/R2).
pub struct Engine {
    pub lookup: Box<dyn Fn() -> Option<Tools> + Send>,
    pub command: fn(&Tools, &str) -> Vec<String>,
}

impl Engine {
    /// Every tool on `PATH`, looked up again on every wake (§5.3-A), run through `ocr::command`.
    pub fn system() -> Self {
        Self {
            lookup: Box::new(|| Tools::resolve(&std::env::var_os("PATH")?)),
            command: resolved_command,
        }
    }
}

/// The one store operation the OCR worker performs, behind a trait so a test can make it fail
/// (TASK-3.1.4-R2). The reader side still comes from [`StoreWorkerHandle`].
pub(crate) trait OcrTitleStore {
    fn set_ocr_title(&self, id: i64, text: Option<String>) -> Result<bool, StoreError>;
}

impl OcrTitleStore for StoreWorkerHandle {
    fn set_ocr_title(&self, id: i64, text: Option<String>) -> Result<bool, StoreError> {
        self.set_ocr_title_blocking(id, text)
    }
}

/// Starts the thread; `wake` fires once per stored image item (the store worker's `ocr_rx`).
pub fn spawn(worker: StoreWorkerHandle, wake: Receiver<()>) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("coppy-ocr".to_string())
        .spawn(move || run(worker, wake, Engine::system()))
        .map(|_| ())
}

fn run(worker: StoreWorkerHandle, wake: Receiver<()>, engine: Engine) {
    let mut installed: Option<Vec<String>> = None;
    // Rows the store refused to close stay skipped until the app restarts (TASK-3.1.4-R2).
    let mut refused = HashSet::new();
    // Start-up: pre-existing waiting images get their turn without a stored copy to wake them.
    drain(&worker, &worker, &engine, &mut installed, &mut refused);
    while wake.recv_blocking().is_ok() {
        drain(&worker, &worker, &engine, &mut installed, &mut refused);
    }
}

/// Every row taken ends in state 1 or 2; a batch holding only rows already taken in this drain
/// (their writes failed) ends it, so a broken store cannot loop Tesseract (TASK-3.1.4-R1).
/// `refused` carries the ids whose write failed into later wakes (TASK-3.1.4-R2).
pub(crate) fn drain(
    worker: &StoreWorkerHandle,
    store: &dyn OcrTitleStore,
    engine: &Engine,
    installed: &mut Option<Vec<String>>,
    refused: &mut HashSet<i64>,
) {
    let reader = worker.reader().clone();
    let Some(tools) = (engine.lookup)() else {
        return;
    };
    // `--list-langs` runs once per process: installing a language needs a restart, Tesseract
    // itself does not.
    let langs = ocr::languages(installed.get_or_insert_with(|| list_langs(&tools.tesseract)));
    let words = (engine.command)(&tools, &langs);
    let mut taken = HashSet::new();
    loop {
        let Ok(queue) = reader.ocr_queue_blocking(BATCH) else {
            return;
        };
        let fresh: Vec<(i64, [u8; 32])> = queue
            .iter()
            .filter(|(id, _)| !refused.contains(id) && taken.insert(*id))
            .copied()
            .collect();
        if fresh.is_empty() {
            return;
        }
        for (id, hash) in fresh {
            let text = match reader.read_content_by_hash_blocking(hash, "image/png") {
                Err(_) => {
                    info!(id, "ocr skipped (unreadable)");
                    None
                }
                Ok(png) => recognise(id, &words, &png),
            };
            close(refused, store, id, text);
        }
        if queue.len() < BATCH {
            return;
        }
    }
}

/// Fails closed (security MEDIUM 2): only a PNG whose IHDR is within 25 MP reaches Tesseract.
fn recognise(id: i64, words: &[String], png: &[u8]) -> Option<String> {
    let Some((width, height)) = ocr::png_dimensions(png) else {
        info!(id, "ocr skipped (no PNG header)");
        return None;
    };
    if u64::from(width) * u64::from(height) > MAX_PIXELS {
        info!(id, width, height, "ocr skipped (too large)");
        return None;
    }
    let text = run_tesseract(words, png);
    match &text {
        Some(title) => info!(id, bytes = title.len(), "ocr recognised"),
        None => info!(id, "ocr failed (no text, exit, cap or timeout)"),
    }
    text
}

/// One retry, then the row joins the skip set: a store that refuses writes (disk full) is
/// exactly when another Tesseract run is wasted (TASK-3.1.4-R2).
fn close(refused: &mut HashSet<i64>, store: &dyn OcrTitleStore, id: i64, text: Option<String>) {
    if store.set_ocr_title(id, text.clone()).is_ok() || store.set_ocr_title(id, text).is_ok() {
        return;
    }
    warn!(id, "ocr title not stored; skipping the row until restart");
    refused.insert(id);
}

/// Security LOW 5: an empty or relative `PATH` entry would resolve against the working directory.
pub(crate) fn find_on_path(path: &OsStr, binary: &str) -> Option<PathBuf> {
    std::env::split_paths(path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(binary))
        .find(|candidate| candidate.is_file())
}

/// `ocr::command` with every bare tool name replaced by the absolute paths the lookup found.
fn resolved_command(tools: &Tools, langs: &str) -> Vec<String> {
    ocr::command(
        &ocr::ToolPaths {
            prlimit: &tools.prlimit,
            nice: &tools.nice,
            ionice: &tools.ionice,
            tesseract: &tools.tesseract,
        },
        langs,
    )
}

/// What Preferences → Advanced says about text recognition (C-039): recognised only when the run
/// has every tool it needs, with the version and the languages Tesseract reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OcrStatus {
    On {
        version: String,
        languages: Vec<String>,
    },
    Off,
}

/// "tesseract 5.5.0" (or "tesseract v4.1.1") on the first line of `--version`.
pub fn parse_version(output: &str) -> Option<String> {
    let first = output.lines().next()?;
    let version = first.split_whitespace().nth(1)?.trim_start_matches('v');
    version
        .starts_with(|c: char| c.is_ascii_digit())
        .then(|| version.to_string())
}

/// How long the page waits for `tesseract --version` before it says Off and moves on.
const STATUS_TIMEOUT: Duration = Duration::from_secs(3);
/// A version line and a language list fit well inside this.
const STATUS_OUTPUT_CAP: u64 = 64 * 1024;
/// The recognised text of one image; `prlimit` bounds the child's memory, not our copy of its output.
const OCR_OUTPUT_CAP: u64 = 1024 * 1024;
/// How long a collector may outlive its child: a grandchild that inherited the pipe keeps it
/// open after the kill, and the thread then waits for an EOF that never comes (TASK-4.1.4-R1).
const COLLECT_GRACE: Duration = Duration::from_secs(1);

/// Reads at most `cap` bytes of `pipe` on its own thread; the result arrives on the channel.
fn collect_capped(pipe: Option<impl Read + Send + 'static>, cap: u64) -> mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut out = Vec::new();
        if let Some(pipe) = pipe {
            let _ = pipe.take(cap).read_to_end(&mut out);
        }
        let _ = tx.send(out);
    });
    rx
}

/// Runs the tools: blocks for tens of milliseconds, so never on the GTK thread.
pub fn status(path: &OsStr) -> OcrStatus {
    status_within(path, STATUS_TIMEOUT)
}

fn status_within(path: &OsStr, timeout: Duration) -> OcrStatus {
    let Some(tools) = Tools::resolve(path) else {
        return OcrStatus::Off;
    };
    let Some(text) = tesseract_text(&tools.tesseract, "--version", timeout) else {
        return OcrStatus::Off;
    };
    let Some(version) = parse_version(&text) else {
        return OcrStatus::Off;
    };
    // `osd` is Tesseract's script detector, not a language anyone reads.
    let languages = tesseract_text(&tools.tesseract, "--list-langs", timeout)
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with("List of") && *line != "osd")
        .map(str::to_string)
        .collect();
    OcrStatus::On { version, languages }
}

/// What `tesseract <arg>` printed (stdout, then stderr), or `None` when it did not start or
/// outlived `timeout` and was killed: a hung binary must not pin a thread each time the page shows.
fn tesseract_text(tesseract: &Path, arg: &str, timeout: Duration) -> Option<String> {
    let mut child = std::process::Command::new(tesseract)
        .arg(arg)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .ok()?;
    let stdout = collect_capped(child.stdout.take(), STATUS_OUTPUT_CAP);
    let stderr = collect_capped(child.stderr.take(), STATUS_OUTPUT_CAP);
    let deadline = Instant::now() + timeout;
    let finished = loop {
        match child.try_wait() {
            Ok(Some(_)) => break true,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(POLL),
            Ok(None) | Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break false;
            }
        }
    };
    let stdout = stdout.recv_timeout(COLLECT_GRACE).ok()?;
    let stderr = stderr.recv_timeout(COLLECT_GRACE).ok()?;
    finished.then(|| {
        format!(
            "{}{}",
            String::from_utf8_lossy(&stdout),
            String::from_utf8_lossy(&stderr)
        )
    })
}

fn list_langs(tesseract: &Path) -> Vec<String> {
    list_langs_within(tesseract, STATUS_TIMEOUT)
}

/// The same timeout and output cap as the page's status check (TASK-3.1.4-R5).
fn list_langs_within(tesseract: &Path, timeout: Duration) -> Vec<String> {
    tesseract_text(tesseract, "--list-langs", timeout)
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with("List of"))
        .map(str::to_string)
        .collect()
}

/// The command with the PNG on stdin, a 10 s deadline and stdout/stderr never logged (§16.4
/// item 5, §16.5). The watchdog kills through the `Child`, never a PID that may be recycled.
fn run_tesseract(words: &[String], png: &[u8]) -> Option<String> {
    let (program, args) = words.split_first()?;
    let mut child = std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let mut stdin = child.stdin.take()?;
    let png = png.to_vec();
    // Not joined: a grandchild holding the pipe's read end would keep the writer blocked.
    std::thread::spawn(move || {
        let _ = stdin.write_all(&png);
    });
    let collector = collect_capped(child.stdout.take(), OCR_OUTPUT_CAP);

    let deadline = Instant::now() + TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(POLL),
            Ok(None) | Err(_) => {
                warn!("ocr killed after the timeout");
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let out = collector.recv_timeout(COLLECT_GRACE).ok()?;
    if !status?.success() {
        return None;
    }
    // Output that fills the cap may be cut off by it: a truncated text is not stored.
    if out.len() as u64 >= OCR_OUTPUT_CAP {
        return None;
    }
    ocr::clean(&out)
}

#[cfg(test)]
#[path = "ocr_worker_tests.rs"]
mod tests;
