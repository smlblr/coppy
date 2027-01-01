# Coppy

A clipboard history manager for the Linux desktop: press a shortcut, type a few letters, and put something you copied earlier back on the clipboard or straight into the window you were in.

Coppy is a clipboard manager for GNOME and KDE Plasma on Wayland, based on [Maccy](https://github.com/p0deje/Maccy) for macOS. It is written from scratch in Rust with GTK 4 and libadwaita, keeps Maccy's keyboard-first way of working, and adds its own features for Linux.

<p align="center">
  <img src="docs/screenshots/popup-light.png" alt="The Coppy popup: a search field, two pinned items, the clipboard history with Ctrl+1 to Ctrl+8 shortcuts, and the Clear, Preferences, About and Quit footer" height="400">
  <img src="docs/screenshots/popup-preview-dark.png" alt="The Coppy popup in dark mode with the preview pane open on a copied code snippet, showing its source application and copy times" height="400">
</p>

> **Status:** early, version 0.1.0. It runs on GNOME 46, 48, 50 and 51 (Wayland) and has been tested on Ubuntu 24.04, Debian 13 and Ubuntu 26.04; on GNOME 51 (Ubuntu 26.10) only in an automated headless session so far. KDE Plasma support is not finished yet. There are no prebuilt packages yet: you build the `.deb` yourself (see below).

## What it does

- **Opens on `Alt+V`** (changeable) and closes when it loses focus. Everything works from the keyboard.
- **Search as you type** — exact, fuzzy, regular expression, or mixed — over everything you copied: text, rich text, images and files.
- **Copy or paste.** `Return` puts the item back on the clipboard; `Alt+Return` pastes it into the window you came from; `Alt+Shift+Return` pastes it without formatting. A setting swaps copy and paste. `Ctrl+1`–`Ctrl+9` pick the first nine items directly.
- **Pins.** Pin items you use often (`Alt+P`), give each a letter to select it with (`Ctrl+B`, `Ctrl+C`, …), and reorder them.
- **Preview pane** for long text, images, file lists and copy details (which app, when, how many times), with an editor for an item's title, pin letter and text.
- **Text from images** (optional): copy the text in a copied screenshot when [Tesseract](https://github.com/tesseract-ocr/tesseract) is installed.
- **Stays out of private things:** ignore copies from chosen applications, of chosen content types, or matching a regular expression; pause capture, or skip just the next copy, from the panel icon.
- **Limits you set:** history size by count and by megabytes; clear the history (pins kept) or clear everything.
- **A command line** for scripts: `coppy get`, `coppy select`, `coppy delete`, `coppy clear` (see below).
- **43 languages**, reusing Maccy's translations where the text is the same.

Nothing leaves your computer. The history is a SQLite database in `$XDG_DATA_HOME/coppy` (by default `~/.local/share/coppy`), readable only by you.

## How it is built

| Part | Path | What it does |
|---|---|---|
| `coppy-core` | `crates/core` | History store (SQLite), search, capture rules and the `io.github.smlblr.Coppy` D-Bus service. No GTK. |
| `coppy` | `crates/app` | The GTK 4 / libadwaita app: popup, preview, preferences, panel icon. The `coppy` binary. |
| `coppy-desktop` | `crates/desktop` | The desktop backend: talks to the GNOME Shell extension. |
| `coppy-cli` | `crates/cli` | The command line, run by the same `coppy` binary. |
| GNOME Shell extension | `gnome-extension/` | A small GJS bridge. On Wayland only the shell can see clipboard changes, place a window and paste into another app, so it does those and forwards them to the app over the session bus. |
| Packaging | `packaging/`, `scripts/package/` | Builds one `.deb` per distribution inside that distribution's container. |

## Install

You need Docker and about 10 GB of free disk space for the build image. Pick the target that matches your system: `ubuntu-24.04`, `debian-13` or `ubuntu-26.04`.

```bash
git clone https://github.com/smlblr/coppy.git
cd coppy
CARGO_BUILD_JOBS=4 scripts/package/build.sh ubuntu-24.04
```

The first run builds the container image and takes several minutes; the build itself goes to `target/packages/`. The package lands in `target-packages/<target>/`:

```bash
sudo apt install ./target-packages/ubuntu-24.04/coppy_*.deb
```

Then:

1. **Log out and back in.** GNOME Shell loads a newly installed extension only at login.
2. On first start Coppy shows a Welcome window. If the extension is not enabled yet, press **Enable** there (or run `gnome-extensions enable coppy@smlblr.github.io`) and log out once more.
3. Press `Alt+V`.

Coppy starts at every login after that; turn it off in Preferences → General → *Launch at login*. For text from images, also install `tesseract-ocr` (the package recommends it).

To remove it: `sudo apt purge coppy`. Your history in `~/.local/share/coppy` stays until you delete it.

## Command line

```text
coppy toggle                          open or close the popup
coppy get [N] [--mime TYPE] [--json]  print item N (default 1)
coppy select N [--paste]              put item N on the clipboard (and paste it)
coppy delete N                        delete item N
coppy clear [--all] [--yes]           clear the history (--all also removes pins)
```

The CLI starts the app if it is not running. `select --paste` pastes into another window only when *Allow coppy select --paste* is on in Preferences → Advanced; otherwise it copies.

## Development

Build dependencies (Debian/Ubuntu names): `libgtk-4-dev`, `libadwaita-1-dev`, `libglib2.0-dev-bin`, `gettext`, `pkg-config`, `build-essential` and a stable Rust toolchain (`rust-toolchain.toml`). The tests also need `dbus` and `gjs`.

```bash
cargo run -p coppy                 # the app (stop an installed one first: systemctl --user stop coppy.service)
scripts/install-extension.sh       # copy the extension to ~/.local/share/gnome-shell/extensions, then log out and in
scripts/verify.sh                  # format, clippy, unit and D-Bus tests, extension tests, translation check
```

`scripts/headless-shell.sh -- <command>` runs a command inside an isolated headless GNOME Shell; the `scripts/check-*.sh` and `tests/e2e/run.sh` integration checks use it. Screenshots and measurements from the checks go to `target/evidence/`; a `scripts/local.env` (ignored by git, variables in `.env.example`) can move that and the package build folder. Translations live in `po/` (see `po/README.md`), packaging and its test machines are described in `packaging/README.md`. `spikes/` holds early experiments and is not part of the product.

IDs such as `TASK-2.3.4`, `ADR-016` or `C-037` in commit messages, comments and documents refer to the maintainer's planning records, which are not part of this repository.

## Licence

MIT — see [`LICENSE`](LICENSE). Coppy is derived from Maccy (MIT, © Alex Rodionov); its fuzzy search is a port of fuse-swift. The notices for Maccy, fuse-swift and SwiftHEXColors are in [`LICENSES/`](LICENSES/).
