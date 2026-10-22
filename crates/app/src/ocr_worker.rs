//! The `linuxxy-ocr` thread (TASK-3.1.4; PROJECT-PLAN §5.3-A): blocks on a channel — idle it holds
//! no timer — wakes when an image is stored (or at start-up), and answers through the store
//! worker (ADR-010: the worker never writes).

use std::io::Write;
use std::path::PathBuf;
use std::sync::mpsc;

use async_channel::Receiver;
use linuxxy_core::ocr::{self, MAX_PIXELS, TIMEOUT};
use linuxxy_desktop::store_worker::StoreWorkerHandle;
use tracing::{info, warn};

/// Starts the thread; `wake` fires once per stored image item (the store worker's `ocr_rx`).
pub fn spawn(worker: StoreWorkerHandle, wake: Receiver<()>, locale: String) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("linuxxy-ocr".to_string())
        .spawn(move || run(worker, wake, locale))
        .map(|_| ())
}

fn run(worker: StoreWorkerHandle, wake: Receiver<()>, locale: String) {
    let mut installed: Option<Vec<String>> = None;
    // Start-up: pre-existing waiting images get their turn without a stored copy to wake them.
    drain(&worker, &mut installed, &locale);
    while wake.recv_blocking().is_ok() {
        drain(&worker, &mut installed, &locale);
    }
}

fn drain(worker: &StoreWorkerHandle, installed: &mut Option<Vec<String>>, locale: &str) {
    let reader = worker.reader().clone();
    let Some(tesseract) = find_on_path("tesseract") else {
        return;
    };
    // `--list-langs` runs once per process: installing a language needs a restart, Tesseract
    // itself does not (§5.3-A looks tesseract up again on every wake).
    let langs = installed.get_or_insert_with(|| list_langs(&tesseract));
    loop {
        let Ok(queue) = reader.ocr_queue_blocking(64) else {
            return;
        };
        let full_batch = queue.len() == 64;
        if queue.is_empty() {
            return;
        }
        for (id, hash) in queue {
            let Ok(png) = reader.read_content_by_hash_blocking(hash, "image/png") else {
                continue;
            };
            if let Some((width, height)) = ocr::png_dimensions(&png) {
                if u64::from(width) * u64::from(height) > MAX_PIXELS {
                    info!(id, width, height, "ocr skipped (too large)");
                    let _ = worker.set_ocr_title_blocking(id, None);
                    continue;
                }
            }
            let text = run_tesseract(&tesseract, langs, locale, &png);
            match &text {
                Some(title) => info!(id, bytes = title.len(), "ocr recognised"),
                None => info!(id, "ocr failed (no text, exit or timeout)"),
            }
            let _ = worker.set_ocr_title_blocking(id, text);
        }
        if !full_batch {
            return;
        }
    }
}

fn find_on_path(binary: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(binary))
        .find(|candidate| candidate.is_file())
}

fn list_langs(tesseract: &std::path::Path) -> Vec<String> {
    let Ok(output) = std::process::Command::new(tesseract)
        .arg("--list-langs")
        .output()
    else {
        return Vec::new();
    };
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with("List of"))
        .map(str::to_string)
        .collect()
}

/// `nice -n 19 ionice -c3 tesseract - - -l <langs>` with the PNG on stdin, a 10 s watchdog and
/// stdout/stderr never logged (§16.4 item 5, §16.5).
fn run_tesseract(
    tesseract: &std::path::Path,
    installed: &[String],
    locale: &str,
    png: &[u8],
) -> Option<String> {
    let langs = ocr::languages(installed, locale);
    let mut words = ocr::command(&langs);
    if words.first().is_some_and(|word| word == "nice") {
        // The wrapper vector ends with "tesseract ...": use the resolved path so a PATH without
        // tesseract still works after the lookup above.
        if let Some(index) = words.iter().position(|word| word == "tesseract") {
            words[index] = tesseract.to_string_lossy().into_owned();
        }
    }
    let mut child = std::process::Command::new(&words[0])
        .args(&words[1..])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let mut stdin = child.stdin.take()?;
    let png = png.to_vec();
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(&png);
    });

    // The only timer: armed per run, disarmed the moment the child answers (§14 idle CPU 0).
    let (done_tx, done_rx) = mpsc::channel::<()>();
    let pid = child.id();
    let watchdog = std::thread::spawn(move || {
        if done_rx.recv_timeout(TIMEOUT).is_err() {
            warn!("ocr killed after the timeout");
            let _ = std::process::Command::new("kill")
                .arg(pid.to_string())
                .status();
        }
    });
    let output = child.wait_with_output();
    let _ = done_tx.send(());
    let _ = writer.join();
    let _ = watchdog.join();
    let output = output.ok()?;
    if !output.status.success() {
        return None;
    }
    ocr::clean(&output.stdout)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    /// A fake Tesseract that never answers is killed after the 10 s watchdog (TASK-3.1.4).
    #[test]
    fn the_watchdog_kills_a_hung_tesseract() {
        let dir = std::env::temp_dir().join(format!("linuxxy-fake-ocr-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("tesseract");
        std::fs::write(&fake, "#!/bin/sh\nexec sleep 30\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let started = std::time::Instant::now();
        let text = run_tesseract(&fake, &["eng".to_string()], "en_US.UTF-8", b"png");
        assert_eq!(text, None, "a killed run recognises nothing");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(15),
            "the watchdog did not end the run"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
