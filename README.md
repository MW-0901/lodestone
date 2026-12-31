# Lodestone

**AprilTag localization for FRC at about 350 poses per second.**

Most tag cameras read the whole image every time. Lodestone reads only a full-width strip of it,
1280×300 pixels, and moves that strip to follow the tags. The camera spends its time on the rows
that matter, so your robot gets a new pose about every 3 ms. Each one is about 4 ms old when it
leaves the camera.

![Lodestone's web page: the strip it reads from the camera's picture, with a tag outlined in it, and the pose on the field, at 354 frames and poses per second](docs/images/web-page.png)

*The camera's web page, following a tag. These are strips from a real camera, played back on a laptop,
so the latency it shows isn't a camera's.*

Lodestar, the desktop app, also finds the best places for your cameras:

![Lodestar's mount chooser: a robot from above with three cameras, and the field with the spots where they see no tag in red](docs/images/mount-chooser.png)

- **Fast:** 354 frames per second on a Raspberry Pi 5, and a pose from nearly every one while a tag
  is in view.
- **Simple to read:** poses arrive over NetworkTables as a standard `Pose2d`, stamped with the time
  the picture was taken. There's a quicker UDP copy if you want it.
- **Easy to keep the same:** the settings of all your cameras can live in a git repository, such as
  your robot code. Lodestar notices when a camera is different, and offers to sync it.
- **Easy to check:** Lodestar, the desktop app, installs Lodestone, starts and stops it, and tests
  each part of it on the bench. Its setup guide goes from a new camera to poses in your robot code.
- **Easy to look back:** every run is recorded. Lodestar plays it back on the field, with a timeline
  to scrub and zoom, and points out where poses stopped and why.

## Status

Lodestone is in development. Downloads for trying it out go on the
[releases page](https://github.com/MW-0901/lodestone/releases).

| | |
|---|---|
| Raspberry Pi 5 with an OV9281 camera | Works |
| Luma P2, Limelight 4 | There's an [image to flash](docs/luma.md), but nobody has tried it on a real one yet |
| Poses over NetworkTables and UDP | Work on the bench; not tried on a robot yet |
| Pose accuracy | Not measured yet |
| Lodestar on Linux | Works |
| Lodestar on Windows | Works |
| Lodestar on macOS (Apple silicon) | It opens, but nobody has used it with a camera yet |

## Get started

1. [Set up a Raspberry Pi](docs/setup.md). For now, that includes building the camera driver
   yourself.
2. Press **Start in bench mode**, hold up a tag, and watch the poses on the camera page.
3. Run the [bench tests](docs/bench-tests.md).
4. [Read the poses](docs/protocol.md) in your robot code.

## Documentation

| | |
|---|---|
| [Setup](docs/setup.md) | From a blank Raspberry Pi to poses, and calibration |
| [Luma P2 and Limelight 4](docs/luma.md) | Flashing it, the first start, and switching off at any time |
| [Bench tests](docs/bench-tests.md) | What each test checks, and what to do when one fails |
| [Robot protocol](docs/protocol.md) | NetworkTables topics and the UDP packet |
| [How it works](docs/how-it-works.md) | From strip to pose, strip timing, and measured speed |
| [Mount chooser](docs/mount-chooser.md) | How Lodestar finds the best places for a robot's cameras |
| [LodestoneLib](vendordep/README.md) | The Java library for robot code |
| [Development](docs/development.md) | Repository layout, building and testing |

## License

GPL-3.0-only (see [LICENSE](LICENSE)), as the [NAPA](crates/napa/licenses/napa/NOTICE) tag
detector requires. The camera driver patch in `driver/` is GPL-2.0-only, like the Linux driver it
changes. The library for robot code in [`vendordep/`](vendordep/README.md) is under the MIT license.

The licenses of everything built into the programs are in
[`crates/lodestone/licenses.txt`](crates/lodestone/licenses.txt) and
[`crates/lodestar/licenses.txt`](crates/lodestar/licenses.txt). The programs show them too: Lodestar
under **About**, and Lodestone on its **System** page and with `lodestone licenses`.
