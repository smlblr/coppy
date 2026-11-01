# `spikes/` — Phase-0 experiments

Everything under `spikes/` is a throwaway experiment that answers one of the four questions in PROJECT-PLAN §2.5 (S1 popup placement, S2 multi-type clipboard without focus, S3 paste keys, S4 a 50 MB image through the shell). **Nothing here ships, and nothing here may become a workspace member or a dependency of a product crate** (PHASE-0.3-PLAN §4, TASK-0.3.2).

- `spikes/gnome-extension/coppy-spike@smlblr.github.io/` is one shared spike extension: extension UUID `coppy-spike@smlblr.github.io`, one module per spike (`s1-placement.js`), controlled through the spike-only bus interface `io.github.smlblr.CoppySpike` at `/io/github/smlblr/CoppySpike` — never part of the product contract. A separate UUID keeps experiment code out of the product extension and lets both be installed at once.
- `spikes/<sN>-<slug>/` holds the spike's own runner and notes, e.g. `spikes/s1-placement/run.sh`.
- Spike Rust programs, when a later spike needs them, get their own `Cargo.toml` here and are excluded from the workspace's default members (`[workspace] exclude`); today none exist, so `cargo metadata --no-deps` lists no package under `spikes/`.

## Install the spike extension

The spike extension runs **only inside the headless harness**: its bus interface lets any session-bus peer read the clipboard, inject keystrokes and take screenshots, so `enable()` refuses unless the harness' `COPPY_SHELL_LOG` is set (M0 milestone review, 2026-10-12). Never install it into your own session. The Phase-0.3 live round ran before this guard; its results are in PROJECT-PLAN §2.5.

In the headless harness the runner asks for it directly — `scripts/headless-shell.sh --extension coppy-spike@smlblr.github.io -- <command>` installs and enables it alongside the product extension in the isolated session.

## Driving a spike

The spike interface is a bus surface, so a runner arms the experiment and then starts the app:

```sh
gdbus call --session --dest io.github.smlblr.CoppySpike --object-path /io/github/smlblr/CoppySpike \
    --method io.github.smlblr.CoppySpike.S1Arm window-created 960 540
```

The runners were written for the maintainer's development workspace (they write into its `verification-archive/<date>_<task>/` and are run through its resource limiter); they are kept as the record of how the questions were answered, not as tools to run. The outcome is written back into PROJECT-PLAN §2.5 by TASK-0.3.6.
