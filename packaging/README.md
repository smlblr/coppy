# packaging/ — how Coppy becomes a `.deb`

One package per target, each built inside that target's container so it compiles and links against that release's own GTK 4 and libadwaita (ADR-022). Nothing here uses `debhelper`.

## The build images (`packaging/containers/<target>/Dockerfile`)

| Target | Base | GTK 4 | libadwaita | Image |
|---|---|---|---|---|
| `ubuntu-24.04` | `ubuntu:24.04` | 4.14.5 | 1.5.0 | 1.6 GB |
| `debian-13` | `debian:13` | 4.18.6 | 1.7.6 | 1.79 GB |
| `ubuntu-26.04` | `ubuntu:26.04` | 4.22.4 | 1.9.1 | 1.73 GB |
| `ubuntu-26.10` (the GNOME 51 test row, not a released package) | `ubuntu:26.10` | 4.24.1 | 1.10.0 | 2.49 GB |

The Dockerfiles differ only in `FROM`. Each holds the target's `libgtk-4-dev`, `libadwaita-1-dev`, `libgtk4-layer-shell-dev` (not Ubuntu 24.04, whose app is built with `--no-default-features`, ADR-025), `libglib2.0-dev-bin`, `gettext`, `pkg-config`, `build-essential` and `lintian`, `rustup` with the exact toolchain 1.99.1 (`rustup-init` 1.29.2, downloaded from its versioned URL and checked against its published sha256; `rust-toolchain.toml` says `stable` for development, so raise both together), and `cargo-deb` 3.8.0. The base images are pinned by digest, so two builds of one commit start from the same base; `apt-get` still installs the current packages. Raise the digest before a release, or when a build fails on a stale base: `docker buildx imagetools inspect <tag>` prints the current one. The toolchain lives in `/opt` (read-only at build time), `CARGO_HOME` is the named volume `coppy-cargo-home-<target>`, and the build user has the host user's ids so the target dir is not root-owned. The container runs with `--cap-drop=ALL --security-opt=no-new-privileges --pids-limit=2048`. `RUSTUP_TOOLCHAIN` is set so rustup never reads `rust-toolchain.toml`, whose extra components the minimal profile lacks.

## `scripts/package/build.sh <target>`

```bash
CARGO_BUILD_JOBS=4 scripts/package/build.sh ubuntu-24.04
```

- Builds the image when it is absent or its Dockerfile changed (the image carries the Dockerfile's hash as a label).
- Runs `cargo build --release --locked -p coppy` with the repository mounted **read-only** at `/src` and the target dir `$COPPY_PACKAGE_TARGET_ROOT/coppy-<target>` mounted at `/target` (default root: `target/packages` in this repository).
- Gives the container `--cpus` and `CARGO_BUILD_JOBS` equal to `CARGO_BUILD_JOBS` (default 4; the container ignores the host's `nice`), plus `--memory 8g`.
- Refuses to run (exit 3) when a `COPPY_PACKAGE_TARGET_ROOT` set by hand does not exist, so a build never lands on another disk when its own is not mounted, or when less than 8 GB is free where Docker keeps its data.

One target at a time: the three images together are about 5 GB and a build cache is not kept beyond the target dirs.

## Measured (2026-10-31, the maintainer's workstation: 12 threads, `CARGO_BUILD_JOBS=4`, `nice -n 10`)

| Target | Release build in the container | The script, image included |
|---|---|---|
| `ubuntu-24.04` | 2 min 37 s | 5 min 20 s (first image build compiles cargo-deb) |
| `debian-13` | 2 min 36 s | 5 min 59 s |
| `ubuntu-26.04` | 2 min 28 s | 4 min 56 s |

Load stayed at 2–4.6 of 12 threads and the package temperature at 58–81 °C with transient samples up to 95 °C during image builds, so the desktop stayed usable. The code compiled on GTK 4.14 / libadwaita 1.5 with no source change: the `v4_14` and `v1_5` floors were already honest.

## The package (`[package.metadata.deb]` in `crates/app/Cargo.toml`)

`build.sh` goes on after the release build, inside the same container: `scripts/package/stage.sh` fills `<target dir>/release/package-stage` (the compiled `.mo` files, the extension with its `gschemas.compiled`, the generated `copyright`), `cargo deb -p coppy --no-build --deb-version <workspace version>~<target tag>` packs it, `lintian` judges it, and the host side copies the one `.deb` to `target-packages/<target>/` (ignored by git).

| Where | What | From |
|---|---|---|
| `/usr/bin/coppy` (0755) | the release binary | `target/release/coppy` |
| `/usr/share/applications/io.github.smlblr.Coppy.desktop` | the entry, translated by `msgfmt --desktop` | `crates/app/data/` |
| `/usr/share/icons/hicolor/{scalable,symbolic}/apps/` | the app icon and the ten glyphs | `crates/app/data/icons/` |
| `/usr/share/glib-2.0/schemas/io.github.smlblr.Coppy.gschema.xml` | the app's schema | `crates/app/data/` |
| `/usr/share/gnome-shell/extensions/coppy@smlblr.github.io/` | `compat.js`, `extension.js`, `metadata.json`, `placement.js`, `protocol.js`, `schemas/` with `gschemas.compiled` | `gnome-extension/`, compiled by `stage.sh` |
| `/usr/share/locale/<code>/LC_MESSAGES/coppy.mo` | 42 catalogues | `po/` |
| `/usr/share/doc/coppy/{copyright,changelog.Debian.gz}` | Coppy's MIT notice and one paragraph per file of `LICENSES/`; the changelog | `scripts/package/copyright.sh`, `packaging/changelog` |
| `/usr/lib/systemd/user/coppy.service` | the user unit: `Type=dbus`, `BusName=io.github.smlblr.Coppy`, `Restart=on-failure`, no `[Install]` | `packaging/systemd/` |
| `/usr/share/dbus-1/services/io.github.smlblr.Coppy.service` | D-Bus activation: `Exec=/usr/bin/coppy`, `SystemdService=coppy.service` | `packaging/dbus/` |
| `/etc/xdg/autostart/io.github.smlblr.Coppy-autostart.desktop` (a conffile) | starts the unit at every login: `systemctl --user start coppy.service` | `packaging/autostart/` |

`packaging/files.list` is the allow-list of exactly these 68 files (every mode `0644` but the binary, every owner `root/root`). Nothing from `crates/*/examples`, `tests/support`, `gnome-extension/tests` or `spikes/` is an asset. There are **no maintainer scripts**: the glib, icon-cache and desktop-database triggers of the distribution's own packages build the caches (ADR-023, C-060).

`Depends` is `$auto` (`dpkg-shlibdeps` inside the target's container); `Recommends: tesseract-ocr`; no `gnome-shell` (KDE installs the same package in M5). The three packages name the same libraries and floors — `libgtk-4-1 (>= 4.13.8)`, `libadwaita-1-0 (>= 1.5~beta)`, `libglib2.0-0t64 (>= 2.64.0)`, `libc6 (>= 2.39)` — because `$auto` reads the symbols the binary uses, and the code stays on the 4.14 / 1.5 floor.

## The start files (TASK-4.2.1, ADR-023)

Nothing enables or starts anything at install time: there is no maintainer script, the unit has no `[Install]` section and is never `enable`d. Three ways in, one process shape:
- **Login:** the autostart entry runs `systemctl --user start coppy.service`. On GNOME `systemd-xdg-autostart-generator` wraps the entry in its own transient unit `app-io.github.smlblr.Coppy\x2dautostart@autostart.service`, which only runs `systemctl`; the app is `coppy.service`'s process, so `Restart=on-failure` covers it. *Launch at login* off hides the entry for one user (TASK-4.2.3).
- **On demand:** any call to the name `io.github.smlblr.Coppy` (the CLI, the extension's shortcut) makes the bus start `coppy.service` through `SystemdService=`. dbus-daemon without a systemd user manager (the headless harness, a container) runs `Exec=` instead.
- **After a crash:** `Restart=on-failure`, `RestartSec=1`. systemd's default start limit (5 starts in 10 s) ends a loop: a start that exits 1 each time (a name held by a squatter, a missing bus) leaves the unit `failed` after 5 s, not retrying for ever. `Type=dbus` counts the unit started when the name is owned; a second start while the app already runs (from the app grid) hands over and exits 0, which systemd ends as `inactive`, not `failed`.

`scripts/package/check-start-files.sh <package root> <target>` (called by `check-deb.sh` on the extracted package) checks the three files: no `[Install]`, `/usr/bin/coppy` everywhere, the unit named in the service file, `desktop-file-validate` on the entry, and `systemd-analyze --user verify` of the unit in the target's own build image, which prints its systemd version (with a stub binary and a positive control: a missing `ExecStart` must fail). `desktop-file-validate` runs on the host, because the build image does not hold `desktop-file-utils` and adding it would rebuild a 1.7 GB image. `scripts/check-activation.sh` proves the activation path on a private bus (below).

## lintian (run inside each target's container by `build.sh`)

0 errors on all three. Warnings that stay:

| Tag | Why it stays |
|---|---|
| `W: no-manual-page` | `coppy --help` is the CLI's documentation for v1; a man page is polish for a later release. |
| `W: wrong-name-for-changelog-of-native-package` | `cargo-deb` always names the changelog `changelog.Debian.gz`; the version has no Debian revision, so lintian takes the package as native. The planned version scheme (`<version>~<target>`) wins over lintian's naming. |

Information tags, not warnings: `desktop-entry-lacks-keywords-entry`, `no-md5sums-control-file`, and on Ubuntu 24.04 and Debian 13 `hardening-no-fortify-functions` (Rust's std, not Coppy's C), plus on 24.04 `spelling-error-in-binary` (a dependency's string).

## `scripts/package/check-deb.sh <target> <deb>`

```bash
scripts/package/check-deb.sh ubuntu-24.04 target-packages/ubuntu-24.04/coppy_0.1.0~ubuntu24.04_amd64.deb
```

Exit 0 means all of this held; any failure prints a `FAIL:` line and the script exits 1.

- **Control fields:** `Package: coppy`, a `Version` ending in `~<target tag>`, `amd64`, `Recommends` names `tesseract-ocr`, `Depends` does not name `gnome-shell`, no maintainer script in the archive.
- **Contents**, from `dpkg-deb -c`: the file list equals `packaging/files.list` (`<` lines are in the list only, `>` lines in the package only); every owner is `0/0`; no setuid, setgid, sticky or world-writable mode; nothing under `/usr/local`, `/home`, `/root`, `/tmp` or `/var`; none of `examples`, `coppy-fixture`, `read_history`, `serve_app1`, `coppy-test-source` or `tests/` in a path. A change to what ships is a change to `files.list` in the same commit.
- **A clean install** in a fresh container of the target's *plain base image* (`apt-get install -y --no-install-recommends ./coppy.deb`; the build image would hide a missing runtime dependency). Container images drop locales and docs through `dpkg`'s `path-exclude`, so the check removes `/etc/dpkg/dpkg.cfg.d/excludes` first: a real machine has no such file. Then every listed file exists, `coppy --help` prints usage, `gsettings list-keys io.github.smlblr.Coppy` lists the keys (the glib trigger compiled the schema), the extension's `gschemas.compiled` exists, 42 `.mo` files are installed, `scripts/release-paths.sh` finds no build-tree path in `/usr/bin/coppy`, and `icon-theme.cache` is newer than the icons (the `hicolor-icon-theme` trigger).
- **A purge:** `apt purge coppy` leaves none of the package's files, `gsettings list-schemas | grep -c Coppy` prints 0, and a before/after file snapshot holds no Coppy path. The packages it pulled in remain installed (the purge does not own them), so the snapshot's other differences are only counted.

The base images are pulled by Docker on first use (a few MB: the layers are the ones the build images already use). `apt` needs the distribution's mirrors.

What `check-deb.sh` does **not** prove: that the app runs. `coppy --help` shows the libraries link, nothing starts GTK in the container, so a runtime-only need (an icon theme, a dconf backend, `tesseract`, which is a Recommends) is first seen in the test VMs (below). The release-only code (`#[cfg(not(debug_assertions))]`) is not run by `verify.sh`; `check-install.sh` greps the installed binary for `/usr/share/icons/hicolor/symbolic/apps`, and `cargo test --release -p coppy --bin coppy tray::tests` runs the test that names it.

## The test images (`packaging/containers/<target>/Dockerfile.test`, TASK-4.3.1)

`coppy-test:<target>` is `coppy-build:<target>` plus `gnome-shell`, `mutter`, `gjs`, `dbus`, `dconf-gsettings-backend`, `jq`, `sqlite3`, `tesseract-ocr`, `wl-clipboard`, `xterm` and `xwayland`. It is a separate file (not a stage of the build `Dockerfile`) so a change here never rebuilds the package image. Set `COPPY_TARGET=ubuntu-24.04|debian-13|ubuntu-26.10` (or `scripts/headless-shell.sh --target <t> -- <command>`) and a check script re-runs itself inside it through `scripts/target-exec.sh`: the repository and `COPPY_EVIDENCE_ROOT` are mounted at their host paths, the target dir is `$COPPY_PACKAGE_TARGET_ROOT/coppy-test-<target>` at `/target`, `CARGO_HOME` is the build volume. GNOME Shell: 46.0 (mutter 46.2) on `ubuntu-24.04`, 48.7 on `debian-13`, 51.0 on `ubuntu-26.10`.

What a headless `gnome-shell` needs in a container, each found by its error (never `--privileged`, no seccomp change, `--cap-drop=ALL --security-opt=no-new-privileges` as in the build):

| Error | Fix |
|---|---|
| `Gio.IOErrorEnum: Could not connect` in `loginManager.js` | the image's `/run/systemd/seats` makes the shell expect logind and the system bus; the test image removes the directory, so the dummy login manager is used |
| the same error in `endSessionDialog.js`, `accountsservice` warnings | the shell opens the system bus at start: `scripts/container-entry.sh` starts a private one (`scripts/container-system-bus.conf`) at `/run/dbus/system_bus_socket`, which the image makes writable for the build user |
| No error, but no panel slide-in from GNOME 50 on | without a GPU the shell turns animations off: the harness starts it with `--force-animations` in a container |
| `Failed to open display` from `org.gnome.Shell.Extensions` (the service behind `gnome-extensions`) | 46 tells `gnome-session` about `WAYLAND_DISPLAY` and a headless run has none: the harness sends `UpdateActivationEnvironment` to the bus itself before the command runs |

No GPU, seat or `XDG_RUNTIME_DIR` was needed beyond the harness's own (`libmutter` creates a "surfaceless renderer without GPU"). Warnings that stay and do not matter: `Failed to make thread 'KMS thread' realtime scheduled`, `org.gnome.Shell.CalendarServer`, `ibus-daemon`, `PolicyKit1`, `GeoClue2`, `Missing required core component Settings`.

### KDE test images (TASK-5.1.2, ADR-024)

`coppy-test:debian-13` also carries KWin 6.3.6 (`kwin-wayland`, `wayland-utils`, `libgl1-mesa-dri`, `libcap2-bin`); `coppy-test:ubuntu-26.04` (`Dockerfile.test`, KWin only: GNOME 50 runs on this machine, so `headless-shell.sh` refuses that target) carries KWin 6.6.7 and the tools the checks call. Both carry Konsole and Kate for `check-paste-kde.sh apps` (+0.2 GB each). `scripts/headless-kwin.sh --target debian-13|ubuntu-26.04 [--log FILE] -- <command>` starts `dbus-run-session -- kwin_wayland --virtual --width 1920 --height 1080 --no-lockscreen --xwayland --exit-with-session` with its own `0700` `XDG_RUNTIME_DIR`, `HOME` and XDG dirs, `XDG_CURRENT_DESKTOP=KDE`, `QT_QPA_PLATFORM=wayland`, `LANG=C.UTF-8`; the command runs once `wayland-info` connects (exit 125 if no client can within 30 s), and the log records KWin's version, command line and environment. `KWIN_WAYLAND_NO_PERMISSION_CHECKS` is never set: it would apply to every client, the app included.

| Error | Fix |
|---|---|
| `exec kwin_wayland: Operation not permitted` | the binary carries `cap_sys_nice`, which `no-new-privileges` refuses to exec: the image runs `setcap -r /usr/bin/kwin_wayland` (6.6 then logs "Failed to gain real time thread priority" and carries on) |
| `org_kde_kwin_fake_input` missing even for a client whose `.desktop` lists it (`"applications.menu" not found`) | KService indexes applications only through an XDG menu: the image writes a minimal `/etc/xdg/menus/applications.menu` (`<Include><All/></Include>`); a Plasma install has `plasma-applications.menu`. `wayland-info` gets its own entry (`X-KDE-Wayland-Interfaces=org_kde_kwin_fake_input`), so the globals record proves fake-input the way the app will get it |
| `/tmp/.X11-unix does not exist` (`--xwayland`) | the image creates it `1777` |

No render node is needed: KWin falls back to QPainter by itself ("Configured compositor not supported by Platform. Falling back to defaults"). Only screenshots need one: `org.kde.KWin.ScreenShot2` exists only when KWin composites with OpenGL, so `COPPY_TEST_GPU=1` passes the machine's AMD or Intel render node to the container. On 26.04 the service also needs `kwin-common`, which carries KWin's plugins.

Trust boundary of a test container: it runs this repository's own code (the checks, the tests, the build) with the repository and the evidence folder (`COPPY_EVIDENCE_ROOT`) mounted read-write at their host paths, the default network, and every `COPPY_*` / `E2E_*` variable of the caller; it is not a sandbox for untrusted code. What it does drop: all capabilities, new privileges, the host's session bus, Wayland and D-Bus sockets, and `--privileged`. Keep secrets out of `COPPY_*` variables.

## Test VMs (TASK-4.4.1, ADR-022)

A clean machine of each target with a real GNOME Wayland session, built from the vendor's cloud image when a test needs it and deleted after (a workstation cannot keep three desktops). Everything runs under `qemu:///session`, no root: `~/VMs/base/` holds the three images, `~/VMs/coppy/<target>/` one VM's overlay, cloud-init seed (with the password hash) and SSH key, mode 0700, never in the repository. `COPPY_VM_DIR` moves the folder; with `COPPY_VM_MOUNT` set, every script stops when the folder does not resolve onto that mounted disk, so a VM never fills the home partition.

```bash
nice -n 10 scripts/vm/create.sh ubuntu-26.04 --test-source
scripts/vm/ssh.sh ubuntu-26.04 -- gnome-shell --version      # a command in the session, on its session bus
scripts/vm/destroy.sh ubuntu-26.04                           # domain, overlay, seed, key
```

- **Machine:** 4 vCPUs, 4 GB, a 14 GB qcow2 overlay on the base image (`cache=writeback`: the NTFS mount refuses `O_DIRECT`), virtio disk, virtio-gpu and a SPICE display that only has to exist. One VM at a time: `create.sh` refuses to start a second. QEMU inherits the libvirt daemon's priority, which runs under the caller's `nice` (measured: nice 19); do not run a container build while a VM runs.
- **SSH:** `--network none` plus QEMU's own user netdev (`-netdev user,hostfwd=tcp:127.0.0.1:<port>-:22`) through `--qemu-commandline`. Libvirt's session `user` interface cannot forward a port and `passt` is not installed. The netdev's `-device` needs a fixed PCI address (`addr=0x13`), or it takes slot 2 from the video device. Ports: 2224 (24.04), 2213 (Debian 13), 2226 (26.04), localhost only.
- **Seed:** `packaging/vm/user-data.<ubuntu|debian>.in` and `meta-data.in`, filled by `create.sh` and made into an ISO with `xorriso` (`cloud-localds` and `genisoimage` are not installed). User `tester` with the host's per-VM key and a generated password hash; `ubuntu-desktop-minimal` or `task-gnome-desktop`, `gnome-text-editor`, `gir1.2-gtk-4.0`, `openssh-server`; GDM autologin and idle/lock off through a dconf default; one reboot into the session.
- **What each target needed beyond that:**
  - **All:** GDM's `AutomaticLogin` fires once per boot, so after a logout the VM waited at the greeter for ever; `TimedLoginEnable` with a 1 s delay brings the session back after every logout (the E11 timeline counts that second). Debian's gdm3 reads `daemon.conf`, Ubuntu's `custom.conf`: the same keys go into both.
  - **Debian 13:** the `genericcloud` image boots `linux-image-cloud-amd64`, which has no DRM driver: no `/dev/dri`, gdm loops on "Session never registered" and falls back to X. The seed installs `linux-image-amd64` and purges the cloud kernel (grub would still pick it: `cloud-amd64` sorts above `amd64`).
  - **`--test-source`:** the test-source extension (`tests/support`) and `live-drive.js` go into `tester`'s `~/.local` only; the extension refuses to enable without `COPPY_SHELL_LOG`, which has to be in the *running* user manager (`systemctl --user set-environment`) before the logout that loads it, because an open SSH login keeps the manager alive and it reads `environment.d` only when it starts.
- **Measured (2026-11-01, the maintainer's workstation, 12 threads):**

| Target | Base image | Overlay on disk after provisioning | To the first GNOME session | Peak load / peak package °C |
|---|---|---|---|---|
| `ubuntu-24.04` (GNOME 46.0) | 621,284,352 B | 4.5–4.7 GB | 457 s (`create.sh` ready) | 3.75 / 95 |
| `debian-13` (GNOME 48.7) | 341,114,880 B | 5.8 GB | about 8 min for the install, then the kernel swap above; 850 s as run, with the manual fix | 4.68 / 91 |
| `ubuntu-26.04` (GNOME 50.1) | 859,090,944 B | 4.9 GB | 459 s | 3.71 / 96 |

  Provisioning is the heavy step (the desktop's packages come from each distribution's mirrors; the overlay's growth is their installed size, the download is smaller and was not measured separately). The load stayed under 5 of 12 threads; 91–96 °C are momentary readings in the first minute of the package install, afterwards 60–89 °C.
- **Driving a session:** `tests/install/lib.sh` calls the test source and `org.gnome.Shell.Extensions` over SSH on the session bus, sends keys through Mutter's RemoteDesktop (`tests/e2e/live-drive.js`) and reads every time from the VM's own clock. `tests/install/e11.sh <target>` is E11, `skew.sh` the upgrade with protocol skew.
- **A real logout is not a person's:** `gnome-session-quit --logout` brings the VM back through the timed login, but the SSH logins of the driver keep `user@1000` alive across it (the user manager's PID is recorded in each E11 record), so a unit's start at login is proved with a live manager, not a fresh one. A person's logout on a real machine is the fresh-manager case.

## The upgrade-skew package (TASK-4.4.3, test only)

`scripts/package/build.sh ubuntu-26.04 --skew` builds `target-packages/ubuntu-26.04-skew/coppy_0.1.0+skew~ubuntu26.04_amd64.deb` (its own target dir, so the normal release build is untouched): the app is compiled with `--features protocol-skew-test` (`PROTOCOL_CURRENT` = 2, so `classify` accepts {1, 2}), and `stage.sh` rewrites `PROTOCOL_VERSION` to 2 in the *staged* copy of the extension (the source tree keeps 1). `+skew` sorts above `~ubuntu26.04`, so apt treats it as an upgrade. It never leaves `target-packages/`; `tests/install/skew.sh` installs it over the real package in a 26.04 test VM.
