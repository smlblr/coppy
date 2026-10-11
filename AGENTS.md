# linuxxy — repository rules

The specification, the WBS and the framework live one level up in the workspace (`../../`); this repo holds only the code. Where this file is silent, the workspace `AGENTS.md`, `.agents/rules/*.md` and `project-documents/CONSTITUTION.md` apply in full.

## Crates

| Path | Package | Role |
|---|---|---|
| `crates/core` | `linuxxy-core` (library) | The providing layer: history store, search, the `App1` D-Bus service. No GTK, no GLib main loop, no desktop backend. |
| `crates/app` | `linuxxy` (binary `linuxxy`) | The consuming layer: GTK4/libadwaita app. Depends on `linuxxy-core` and `linuxxy-desktop`; the reverse dependency never exists. |
| `crates/desktop` | `linuxxy-desktop` (library) | The desktop backend: the GNOME bridge health check against the Shell extension (TASK-0.3.1). The core never depends on it; KDE joins it in M5. |

The core package is **`linuxxy-core`** (`linuxxy_core::…`), never `core`: a crate named `core` shadows Rust's built-in one. The specs' `core::search` / `core::rules` mean `linuxxy_core::search` / `linuxxy_core::rules`.

The CLI arrives in M3 as a library the `linuxxy` binary calls, not a second binary (PHASE-0.1-PLAN §2).

## MSRV

`rust-version` in the root `Cargo.toml` is the highest edition-2024 floor and dependency requirement. **Every task that adds a dependency re-runs `cargo +<msrv> check --workspace --all-targets`** and raises the MSRV in `Cargo.toml` and `project-documents/CONSTITUTION.md §15` together when a new dependency demands it (TASK-0.1.1).

## GNOME Shell extension

`gnome-extension/linuxxy@smlblr.github.io/` holds the GJS ESM bridge extension (no build step, no external dependencies, under ~500 lines — ADR-001). It exports only implemented `io.github.smlblr.Linuxxy.GnomeBridge1` members; pure helpers live in `protocol.js` (no `resource:///org/gnome/shell/…` imports) and are tested by `gnome-extension/tests/run.js`. `scripts/install-extension.sh [--data-dir DIR] [--source DIR]` copies the extension (the UUID comes from the source's `metadata.json`) and compiles its schema when it has one, without enabling it or touching dconf (TASK-0.2.3, TASK-0.3.2).

`spikes/` holds the Phase-0 experiments: `spikes/gnome-extension/linuxxy-spike@smlblr.github.io/` is one shared throwaway spike extension (spike-only interface `io.github.smlblr.LinuxxySpike`), `spikes/<sN>-<slug>/` a spike's runner. **Nothing under `spikes/` ships and nothing there may become a workspace member or a product dependency** — `cargo metadata --no-deps` must list no package under it (TASK-0.3.2). `spikes/README.md` has the rules and how to install the spike extension.

`scripts/headless-shell.sh [--log FILE] [--no-extension] [--extension UUID]… [--virtual-monitor WxH]… -- <command> [args…]` runs a command inside an isolated headless `gnome-shell` (`HOME`, `XDG_*`, private `dbus-run-session`, isolated dconf, `--wayland-display linuxxy-test`), exiting with the command's exit code or `125` on harness/readiness failure and tearing down only the PIDs it started. `--extension` installs and enables another extension (found under `gnome-extension/` or `spikes/gnome-extension/`) beside the product one; `--virtual-monitor` repeats for a multi-monitor layout. Known limitation (MILESTONE-0-PLAN §8): headless `gnome-shell` has no real input devices and no focus history, so popup placement (S1) and paste simulation (S3) are judged on the live session; the harness is for D-Bus surfaces, timing (S4) and scripted flows. `scripts/check-extension.sh` runs the `GnomeBridge1` property and introspection probe inside the harness (TASK-0.2.4).

## Verification

The entry points are `scripts/verify.sh` (`cargo fmt --check` → `cargo clippy --all-targets -- -D warnings` → `cargo test` → `gjs -m gnome-extension/tests/run.js`), `scripts/check-extension.sh` (extension integration in headless shell), `scripts/check-bridge.sh` (app ↔ extension bridge health check in both directions, headless shell) and `scripts/coverage.sh` (`cargo llvm-cov`). Bus tests run only under `dbus-run-session`; `crates/core/tests/private_bus.rs` is the guard that fails on the login session bus. From the workspace, run heavy jobs as `python3 .agents/scripts/bounded.py -- bash -c 'cd project-code/linuxxy && scripts/verify.sh'`, `python3 .agents/scripts/bounded.py -- project-code/linuxxy/scripts/check-extension.sh` and `python3 .agents/scripts/bounded.py -- project-code/linuxxy/scripts/check-bridge.sh` (TASK-0.1.2, TASK-0.2.3, TASK-0.2.4, TASK-0.3.1).

## Comments

A comment carries the address of the story, not the story: why the obvious alternative is wrong, at most three lines, pointing at the task, ADR or `C-nnn` (`.agents/rules/coding-conventions.md`).
