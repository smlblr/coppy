# coppy — repository rules

Instructions for AI coding agents working in this repository. The specification and the plan are kept outside it, in the maintainer's development workspace; when this repository is checked out there, that workspace's `AGENTS.md` and rules apply as well. IDs such as `TASK-2.3.4`, `ADR-016` or `C-037` in code and documents point at those records.

## Crates

| Path | Package | Role |
|---|---|---|
| `crates/core` | `coppy-core` (library) | The providing layer: history store, search, the `App1` D-Bus service. No GTK, no GLib main loop, no desktop backend. |
| `crates/app` | `coppy` (binary `coppy`) | The consuming layer: GTK4/libadwaita app. Depends on `coppy-core` and `coppy-desktop`; the reverse dependency never exists. |
| `crates/desktop` | `coppy-desktop` (library) | The desktop backend: the GNOME bridge health check against the Shell extension (TASK-0.3.1). The core never depends on it; KDE joins it in M5. |

The core package is **`coppy-core`** (`coppy_core::…`), never `core`: a crate named `core` shadows Rust's built-in one. The specs' `core::search` / `core::rules` mean `coppy_core::search` / `coppy_core::rules`.

The CLI arrives in M3 as a library the `coppy` binary calls, not a second binary (PHASE-0.1-PLAN §2).

## MSRV

`rust-version` in the root `Cargo.toml` is the highest edition-2024 floor and dependency requirement. **Every task that adds a dependency re-runs `cargo +<msrv> check --workspace --all-targets`** and raises the MSRV in `Cargo.toml` when a new dependency demands it (TASK-0.1.1).

## GNOME Shell extension

`gnome-extension/coppy@smlblr.github.io/` holds the GJS ESM bridge extension (no build step, no external dependencies, under ~500 lines — ADR-001). It exports only implemented `io.github.smlblr.Coppy.GnomeBridge1` members; pure helpers live in `protocol.js` (no `resource:///org/gnome/shell/…` imports) and are tested by `gnome-extension/tests/run.js`. `scripts/install-extension.sh [--data-dir DIR] [--source DIR]` copies the extension (the UUID comes from the source's `metadata.json`) and compiles its schema when it has one, without enabling it or touching dconf (TASK-0.2.3, TASK-0.3.2).

`spikes/` holds the Phase-0 experiments: `spikes/gnome-extension/coppy-spike@smlblr.github.io/` is one shared throwaway spike extension (spike-only interface `io.github.smlblr.CoppySpike`), `spikes/<sN>-<slug>/` a spike's runner. **Nothing under `spikes/` ships and nothing there may become a workspace member or a product dependency** — `cargo metadata --no-deps` must list no package under it (TASK-0.3.2). `spikes/README.md` has the rules and how to install the spike extension.

`scripts/headless-shell.sh [--log FILE] [--no-extension] [--extension UUID]… [--virtual-monitor WxH]… -- <command> [args…]` runs a command inside an isolated headless `gnome-shell` (`HOME`, `XDG_*`, private `dbus-run-session`, isolated dconf, `--wayland-display coppy-test`), exiting with the command's exit code or `125` on harness/readiness failure and tearing down only the PIDs it started. `--extension` installs and enables another extension (found under `gnome-extension/` or `spikes/gnome-extension/`) beside the product one; `--virtual-monitor` repeats for a multi-monitor layout. Known limitation (MILESTONE-0-PLAN §8): headless `gnome-shell` has no real input devices and no focus history, so popup placement (S1) and paste simulation (S3) are judged on the live session; the harness is for D-Bus surfaces, timing (S4) and scripted flows. `scripts/check-extension.sh` runs the `GnomeBridge1` property and introspection probe inside the harness (TASK-0.2.4).

## Verification

The entry points are `scripts/verify.sh` (`cargo fmt --check` → `cargo clippy --all-targets -- -D warnings` → `cargo test` → `gjs -m gnome-extension/tests/run.js`), `scripts/check-extension.sh` (extension integration in headless shell), `scripts/check-bridge.sh` (app ↔ extension bridge health check in both directions, headless shell) and `scripts/coverage.sh` (`cargo llvm-cov`). Bus tests run only under `dbus-run-session`; `crates/core/tests/private_bus.rs` is the guard that fails on the login session bus. These run for minutes and use every core: on a shared machine, run them with `nice -n 10` (TASK-0.1.2, TASK-0.2.3, TASK-0.2.4, TASK-0.3.1). The check, measurement and package scripts read per-checkout settings from `scripts/local.env` (ignored by git; the variables are in `.env.example`): where evidence and package builds go, and the disk the test VMs must live on.

## Comments

A comment carries the address of the story, not the story: why the obvious alternative is wrong, at most three lines, pointing at the task, ADR or `C-nnn`.
