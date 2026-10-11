//! S4 spike, app side (TASK-0.3.5): for each run, create a pipe, hand its write end to the spike
//! extension's `S4Read`, drain the read end to a file and report the numbers.
//!
//! Throwaway: excluded from the workspace (`spikes/*`), nothing here ships.
use std::io::{Read, Write};
use std::os::fd::{FromRawFd, OwnedFd as StdOwnedFd};
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::time::{Duration, Instant};

use zbus::zvariant::OwnedFd;

const SPIKE_DEST: &str = "io.github.smlblr.LinuxxySpike";
const SPIKE_PATH: &str = "/io/github/smlblr/LinuxxySpike";
const SPIKE_IFACE: &str = "io.github.smlblr.LinuxxySpike";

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

/// The shell's resident set, in kB, from `/proc/<pid>/status`.
fn rss_kb(pid: u32) -> u64 {
    let Ok(status) = std::fs::read_to_string(format!("/proc/{pid}/status")) else {
        return 0;
    };
    status
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))
        .and_then(|value| value.split_whitespace().next())
        .and_then(|kb| kb.parse().ok())
        .unwrap_or(0)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 5 {
        eprintln!("usage: s4-stream-spike <mime> <out-dir> <runs> <shell-pid>");
        std::process::exit(2);
    }
    let mime = args[1].clone();
    let out_dir = PathBuf::from(&args[2]);
    let runs: usize = args[3].parse().expect("runs");
    let shell_pid: u32 = args[4].parse().expect("shell pid");
    let label = mime.replace(['/', ';', '.'], "_");

    zbus::block_on(async move {
        let connection = zbus::Connection::session().await.expect("session bus");
        for run in 1..=runs {
            let (read_fd, write_fd) = pipe().expect("pipe");
            let rss_before = rss_kb(shell_pid);
            let peak = Arc::new(AtomicU64::new(rss_before));
            let sampling = Arc::new(AtomicBool::new(true));

            // The reader must drain from the start: a pipe holds 64 KiB, so a late reader blocks
            // the shell's transfer (TASK-0.3.5's back-pressure note).
            let sampler = {
                let peak = Arc::clone(&peak);
                let sampling = Arc::clone(&sampling);
                std::thread::spawn(move || {
                    while sampling.load(Ordering::Relaxed) {
                        let rss = rss_kb(shell_pid);
                        peak.fetch_max(rss, Ordering::Relaxed);
                        std::thread::sleep(Duration::from_millis(20));
                    }
                })
            };
            let reader = std::thread::spawn(move || {
                let mut file = std::fs::File::from(read_fd);
                let mut data = Vec::new();
                file.read_to_end(&mut data).expect("drain the pipe");
                data
            });

            let started = Instant::now();
            connection
                .call_method(
                    Some(SPIKE_DEST),
                    SPIKE_PATH,
                    Some(SPIKE_IFACE),
                    "S4Read",
                    &(mime.clone(), OwnedFd::from(write_fd)),
                )
                .await
                .expect("S4Read");
            let data = reader.join().expect("reader thread");
            let wall_ms = started.elapsed().as_millis();
            sampling.store(false, Ordering::Relaxed);
            sampler.join().ok();

            let path = out_dir.join(format!("s4-{label}-{run}.bin"));
            let mut file = std::fs::File::create(&path).expect("create output");
            file.write_all(&data).expect("write output");
            file.sync_all().expect("fsync");

            println!(
                "run mime={mime} n={run} bytes={} wall_ms={wall_ms} rss_before_kb={rss_before} \
                 rss_peak_kb={} file={}",
                data.len(),
                peak.load(Ordering::Relaxed),
                path.display()
            );
        }
    });
}
