# linuxxy — repository rules

The specification, the WBS and the framework live one level up in the workspace (`../../`); this repo holds only the code. Where this file is silent, the workspace `AGENTS.md`, `.agents/rules/*.md` and `project-documents/CONSTITUTION.md` apply in full.

## Crates

| Path | Package | Role |
|---|---|---|
| `crates/core` | `linuxxy-core` (library) | The providing layer: history store, search, the `App1` D-Bus service. No GTK, no GLib main loop, no desktop backend. |
| `crates/app` | `linuxxy` (binary `linuxxy`) | The consuming layer: GTK4/libadwaita app. Depends on `linuxxy-core`; the reverse dependency never exists. |

The core package is **`linuxxy-core`** (`linuxxy_core::…`), never `core`: a crate named `core` shadows Rust's built-in one. The specs' `core::search` / `core::rules` mean `linuxxy_core::search` / `linuxxy_core::rules`.

The CLI arrives in M3 as a library the `linuxxy` binary calls, not a second binary (PHASE-0.1-PLAN §2).

## MSRV

`rust-version` in the root `Cargo.toml` is the highest edition-2024 floor and dependency requirement. **Every task that adds a dependency re-runs `cargo +<msrv> check --workspace --all-targets`** and raises the MSRV in `Cargo.toml` and `project-documents/CONSTITUTION.md §15` together when a new dependency demands it (TASK-0.1.1).

## GNOME Shell extension

`gnome-extension/linuxxy@smlblr.github.io/` holds the GJS ESM bridge extension (no build step, no external dependencies, under ~500 lines — ADR-001). It exports only implemented `io.github.smlblr.Linuxxy.GnomeBridge1` members; pure helpers live in `protocol.js` (no `resource:///org/gnome/shell/…` imports) and are tested by `gnome-extension/tests/run.js`. `scripts/install-extension.sh [--data-dir DIR]` copies the extension and compiles `schemas/org.gnome.shell.extensions.linuxxy.gschema.xml` in the destination without enabling it or touching dconf (TASK-0.2.3).

## Verification

The entry points are `scripts/verify.sh` (`cargo fmt --check` → `cargo clippy --all-targets -- -D warnings` → `cargo test` → `gjs -m gnome-extension/tests/run.js`) and `scripts/coverage.sh` (`cargo llvm-cov`). Bus tests run only under `dbus-run-session`; `crates/core/tests/private_bus.rs` is the guard that fails on the login session bus. From the workspace, run heavy jobs as `python3 .agents/scripts/bounded.py -- bash -c 'cd project-code/linuxxy && scripts/verify.sh'` (TASK-0.1.2, TASK-0.2.3).

## Comments

A comment carries the address of the story, not the story: why the obvious alternative is wrong, at most three lines, pointing at the task, ADR or `C-nnn` (`.agents/rules/coding-conventions.md`).
