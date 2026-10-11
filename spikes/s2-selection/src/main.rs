//! S2 spike, app side (TASK-0.3.3): answers the spike extension's fd requests for clipboard
//! fixtures, so the shell can own the selection without holding any payload bytes; and acts as the
//! independent reader (a pipe sink) for what the selection actually serves.
//!
//! Throwaway: this package is excluded from the workspace (`spikes/*`) and nothing here ships.
use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::fd::{FromRawFd, OwnedFd as StdOwnedFd};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use zbus::interface;
use zbus::zvariant::OwnedFd;

const BUS_NAME: &str = "io.github.smlblr.LinuxxySpike.S2";
const OBJECT_PATH: &str = "/io/github/smlblr/LinuxxySpike/S2";

/// The offered MIME types and the fixture each serves — PROJECT-PLAN §4.3's stored types plus the
/// aliases it re-offers on write-back.
const FIXTURES: &[(&str, &str)] = &[
    ("text/plain;charset=utf-8", "text.txt"),
    ("text/plain", "text.txt"),
    ("UTF8_STRING", "text.txt"),
    ("STRING", "text.txt"),
    ("TEXT", "text.txt"),
    ("text/html", "html.html"),
    ("image/png", "image.png"),
    ("image/x-linuxxy-5mb", "image-5mb.png"),
    ("text/uri-list", "uri-list.txt"),
];

#[derive(Default)]
struct Sink {
    data: Vec<u8>,
    done: bool,
}

struct S2 {
    fixtures: HashMap<String, PathBuf>,
    sink: Arc<Mutex<Sink>>,
}

#[interface(name = "io.github.smlblr.LinuxxySpike.S2")]
impl S2 {
    /// Serve one fixture over a fresh pipe: a writer thread copies the file into the write end
    /// while the requestor drains the read end, so no payload ever sits in the shell's heap
    /// (PROJECT-PLAN §2.3).
    async fn s2_open(&self, mime: String) -> zbus::fdo::Result<OwnedFd> {
        let path = self
            .fixtures
            .get(&mime)
            .ok_or_else(|| zbus::fdo::Error::Failed(format!("no fixture for {mime}")))?
            .clone();
        let (read_fd, write_fd) = pipe().map_err(|err| zbus::fdo::Error::Failed(err.to_string()))?;
        std::thread::spawn(move || -> std::io::Result<()> {
            let mut file = std::fs::File::open(&path)?;
            // The thread owns the write end; dropping it closes the pipe and ends the read.
            let mut writer = std::fs::File::from(write_fd);
            std::io::copy(&mut file, &mut writer)?;
            writer.flush()
        });
        Ok(OwnedFd::from(read_fd))
    }

    /// Which fixtures this process can serve — the runner prints it as evidence.
    async fn s2_mimes(&self) -> Vec<String> {
        let mut mimes: Vec<String> = self.fixtures.keys().cloned().collect();
        mimes.sort();
        mimes
    }

    /// Hand back the write end of a fresh pipe this process is draining: the independent reader
    /// for whatever the selection serves.
    async fn s2_sink(&self) -> zbus::fdo::Result<OwnedFd> {
        let (read_fd, write_fd) = pipe().map_err(|err| zbus::fdo::Error::Failed(err.to_string()))?;
        let sink = Arc::clone(&self.sink);
        {
            // A fresh sink per read: the previous read's bytes must not mix into this one.
            let mut state = sink.lock().expect("sink lock");
            state.data.clear();
            state.done = false;
        }
        std::thread::spawn(move || {
            let mut reader = std::fs::File::from(read_fd);
            let mut buffer = [0u8; 64 * 1024];
            loop {
                match reader.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => sink
                        .lock()
                        .expect("sink lock")
                        .data
                        .extend_from_slice(&buffer[..read]),
                }
            }
            sink.lock().expect("sink lock").done = true;
        });
        Ok(OwnedFd::from(write_fd))
    }

    /// Write what the sink has received to `path` (a short grace period for the pipe to drain)
    /// and return the byte count.
    async fn s2_sink_dump(&self, path: String) -> zbus::fdo::Result<u64> {
        let started = Instant::now();
        eprintln!("s2-selection-spike: sink dump asked for {path}");
        let deadline = Instant::now() + Duration::from_millis(1500);
        loop {
            if self.sink.lock().expect("sink lock").done || Instant::now() > deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let state = self.sink.lock().expect("sink lock");
        eprintln!(
            "s2-selection-spike: sink dump writing {} bytes after {:?} (eof={})",
            state.data.len(),
            started.elapsed(),
            state.done
        );
        std::fs::write(&path, &state.data)
            .map_err(|err| zbus::fdo::Error::Failed(format!("writing {path}: {err}")))?;
        Ok(state.data.len() as u64)
    }
}

fn pipe() -> std::io::Result<(StdOwnedFd, StdOwnedFd)> {
    let mut fds = [0 as libc::c_int; 2];
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: libc::pipe just wrote two fresh, owned fds.
    Ok(unsafe {
        (
            StdOwnedFd::from_raw_fd(fds[0]),
            StdOwnedFd::from_raw_fd(fds[1]),
        )
    })
}

fn main() {
    let fixtures_dir = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "fixtures".to_string());
    let fixtures_dir = Path::new(&fixtures_dir).to_path_buf();

    let mut fixtures = HashMap::new();
    for (mime, file) in FIXTURES {
        let path = fixtures_dir.join(file);
        if path.exists() {
            fixtures.insert((*mime).to_string(), path);
        } else {
            eprintln!("s2-selection-spike: missing fixture {}", path.display());
        }
    }
    if fixtures.is_empty() {
        eprintln!(
            "s2-selection-spike: no fixtures in {}",
            fixtures_dir.display()
        );
        std::process::exit(2);
    }

    zbus::block_on(async move {
        let connection = zbus::Connection::session().await.expect("session bus");
        connection
            .object_server()
            .at(
                OBJECT_PATH,
                S2 {
                    fixtures,
                    sink: Arc::new(Mutex::new(Sink::default())),
                },
            )
            .await
            .expect("register the S2 object");
        connection
            .request_name_with_flags(BUS_NAME, zbus::fdo::RequestNameFlags::DoNotQueue.into())
            .await
            .expect("own the S2 name");
        eprintln!("s2-selection-spike: serving {} on {BUS_NAME}", OBJECT_PATH);
        std::future::pending::<()>().await
    });
}
