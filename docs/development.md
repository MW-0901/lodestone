# Development

Lodestone and Lodestar are written in Rust.

## Repository layout

| Path | |
|---|---|
| `crates/lodestone/` | The program on the camera: the pipeline (`run`), its web page (`serve`), and the bench tests |
| `crates/lodestone/web/` | The web page's files, which are built into the program |
| `crates/common/` | Settings, field layouts, strip timing, following tags, and the outlier check |
| `crates/napa/` | Tag detection and pose solving, around NAPA's C code |
| `crates/nt/` | NetworkTables, with WPILib's own library, and UDP |
| `crates/lodestar/` | Lodestar, the desktop app |
| `crates/lodestar-core/` | What Lodestar does: finding devices, SSH, installing and testing |
| `vendordep/` | [LodestoneLib](../vendordep/README.md), the Java library for robot code |
| `driver/` | Patch for Raspberry Pi's OV9281 driver, a Makefile that applies it, and what loads it |
| `tools/device-build/` | Builds what goes on the Pi |
| `tools/device-image/` | Makes the image for a Luma, and starts it in QEMU with a pretend camera |
| `tools/rpiboot-build/` | Builds Raspberry Pi's rpiboot, for flashing a Luma |
| `tools/fake-cameras/` | Pretend cameras, to test config sync |
| `tools/licenses/` | Lists the licenses of everything built into the programs |
| `tools/ci/`, `.github/workflows/` | Automatic tests and releases |

## Rust

You need a recent stable Rust, a C++ compiler and `unzip`. The first two scripts download NAPA's
source and WPILib's libraries, and check their hashes.

```sh
crates/napa/fetch-napa.sh
crates/nt/fetch-ntcore.sh
cargo test --workspace --exclude lodestar
```

WPILib's libraries are only set up for Linux so far, on x86-64 and arm64.

### Lodestar

Lodestar also needs [Tauri's system packages](https://v2.tauri.app/start/prerequisites/), and the
program it installs on a device, which is built with podman:

```sh
tools/device-build/build.sh      # slow the first time
LODESTAR_DEVICE_PROGRAM=target/device/aarch64-unknown-linux-gnu/release/lodestone \
    cargo run -p lodestar
```

To flash a Luma, also run `tools/rpiboot-build/build.sh`, and set `LODESTAR_RPIBOOT=target/rpiboot`.

### Testing on a real device

`crates/lodestar-core/tests/live.rs` installs Lodestone on a device, runs the bench tests, and
starts and stops it. The top of the file says how to run it. It needs the camera free and a still
tag in view.

### Testing config sync

`tools/fake-cameras/test.sh` starts three pretend cameras in containers and syncs them with a
throwaway repository. It needs podman.

### Without a camera

`lodestone run --replay FILE` plays back recorded strips. To see them on the web page, at
http://localhost:5800/:

```sh
cargo run --release -p lodestone -- serve --bench -- --replay FILE
```

It uses the settings in `~/.config/lodestone/`, or the file that `LODESTONE_SETTINGS` names.

If you change which CSS classes the page uses, run `crates/lodestone/web/src/build.sh`.
`cargo run -p lodestone-nt --example stand_in NAME` stands in for the robot, for the camera called
NAME.

### Comparison data

The JSON and binary files in `crates/*/tests/fixtures/` are reference results. Most are from the
Python program that Lodestone started as, which got its detection from NAPA and much of its math
from OpenCV; `lens.json` and `mount.json` are fitted with OpenCV. The tests check that the Rust
still gives the same answers. The Python isn't in this repository, so these files can't be made
again from it. If you change what the program is meant to do, change the expected results by hand,
or replace the comparison with a test that says what you want.

## Dependencies and licenses

After adding or updating a dependency, run `tools/licenses/update.sh` and commit the two
`licenses.txt` files it writes. It stops if a dependency's license isn't on the list in
`tools/licenses/about.toml`: only add one there if it can be part of a GPL-3.0-only program. Fonts,
web libraries and C or C++ code aren't found by themselves, so add those to the script.

## Automatic tests

GitHub tests every push to `main` and every pull request, on x86-64 and arm64, and builds both
programs. The result is under **Actions**, as `package`: Lodestar with the program it installs.

For a release, or with **Run workflow** under **Actions**, it also makes the [Luma image](luma.md),
starts it in QEMU, and checks that Lodestone finds a tag.

Nothing there has a camera, so run the [bench tests](bench-tests.md) on a real one before a release.

## Pull requests

`main` only takes pull requests, and only once the automatic tests pass.

## Releases

1. Set `version` in `Cargo.toml`, without `-dev`, and run `cargo check` so that `Cargo.lock` follows.
2. Get that into `main` with a pull request, then tag it there:
   `git tag v0.5.0 && git push origin v0.5.0`. A pushed tag can't be moved or deleted.
3. GitHub tests and builds it, adds [LodestoneLib](../vendordep/README.md) to the `maven` branch, and
   drafts a release. Try the download, edit the notes, and publish it on GitHub.
4. Set `version` to the next one, with `-dev`.

A version like `0.5.0-rc.1` becomes a pre-release.

Robot projects download the library from the `maven` branch, so it's public as soon as the tag's
build passes, before the draft is. A published version never changes.

## Recordings

Lodestar's **Recordings** page lists what a camera has. **Open** plays one back: the poses on the
field, a timeline to scrub and zoom, pictures from the camera, and numbers for the part that shows.
It leaves out the corners of each tag, so it's quicker than **Download**, which gets everything.

**Open a recording** plays back a downloaded `.tar`, with no camera connected.

Lodestone saves each run in `~/lodestone-data/sessions/` on the camera. The `README.md` it writes
there explains every column.

The **System** page lists them, with a report on each and a download. On the camera itself:

```sh
~/.lodestar/lodestone recordings
~/.lodestar/lodestone report latest
```

The same commands work on a computer with a downloaded recording: unpack it and give `report` its folder.
