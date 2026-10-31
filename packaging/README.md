# packaging/ — how Coppy becomes a `.deb`

One package per target, each built inside that target's container so it compiles and links against that release's own GTK 4 and libadwaita (ADR-022). Nothing here uses `debhelper`.

## The build images (`packaging/containers/<target>/Dockerfile`)

| Target | Base | GTK 4 | libadwaita | Image |
|---|---|---|---|---|
| `ubuntu-24.04` | `ubuntu:24.04` | 4.14.5 | 1.5.0 | 1.6 GB |
| `debian-13` | `debian:13` | 4.18.6 | 1.7.6 | 1.79 GB |
| `ubuntu-26.04` | `ubuntu:26.04` | 4.22.4 | 1.9.1 | 1.73 GB |

The three Dockerfiles differ only in `FROM`. Each holds the target's `libgtk-4-dev`, `libadwaita-1-dev`, `libglib2.0-dev-bin`, `gettext`, `pkg-config`, `build-essential` and `lintian`, `rustup` with the `stable` channel `rust-toolchain.toml` names, and `cargo-deb` 3.8.0. The toolchain lives in `/opt` (read-only at build time), `CARGO_HOME` is the named volume `coppy-cargo-home-<target>`, and the build user has the host user's ids so the target dir is not root-owned. `RUSTUP_TOOLCHAIN` is set so rustup never reads `rust-toolchain.toml`, whose extra components the minimal profile lacks.

## `scripts/package/build.sh <target>`

```bash
python3 .agents/scripts/bounded.py --jobs 4 -- project-code/coppy/scripts/package/build.sh ubuntu-24.04
```

- Builds the image when it is absent or its Dockerfile changed (the image carries the Dockerfile's hash as a label).
- Runs `cargo build --release --locked -p coppy` with the repository mounted **read-only** at `/src` and the target dir `<external disk>/linux-offload/cargo-target/coppy-<target>` mounted at `/target`.
- Gives the container `--cpus` and `CARGO_BUILD_JOBS` equal to bounded's `--jobs` (the container ignores the host's `nice`), plus `--memory 8g`.
- Refuses to run when the external disk is not mounted (exit 3, the `OKU-BENI.txt` message) or when less than 8 GB is free where Docker keeps its data.

One target at a time: the three images together are about 5 GB and a build cache is not kept beyond the target dirs.

## Measured (2026-10-31, this workstation: 12 threads, `--jobs 4`, `nice -n 10`)

| Target | Release build in the container | The script, image included |
|---|---|---|
| `ubuntu-24.04` | 2 min 37 s | 5 min 20 s (first image build compiles cargo-deb) |
| `debian-13` | 2 min 36 s | 5 min 59 s |
| `ubuntu-26.04` | 2 min 28 s | 4 min 56 s |

Load stayed at 2–4.6 of 12 threads and the package temperature at 58–81 °C with transient samples up to 95 °C during image builds, so the desktop stayed usable. The code compiled on GTK 4.14 / libadwaita 1.5 with no source change: the `v4_14` and `v1_5` floors were already honest.
