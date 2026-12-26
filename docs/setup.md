# Setup

From a blank Raspberry Pi to poses. For now, you build the camera driver yourself.

## What you need

- A Raspberry Pi 5 with 64-bit Raspberry Pi OS and SSH turned on
- An OV9281 camera module on one of its camera connectors
- A computer with Windows, Linux or macOS on the same network, for Lodestar
- A printed AprilTag from the 36h11 family, the one FRC uses. The default size is FRC's: 6.5 in
  (165.1 mm) across the black square

Don't overclock the Pi. One that ran at 2.8 GHz without extra voltage gave wrong results and
crashed.

## 1. Install the camera driver

Lodestone needs its own version of the OV9281 driver, which can read a strip and move it while the
camera runs. Copy the `driver/` folder to the Pi, and build it there:

```sh
sudo apt install linux-headers-rpi-2712
make        # downloads Raspberry Pi's driver, applies Lodestone's patch, and builds ov9282.ko
```

Then, still on the Pi:

1. In `/boot/firmware/config.txt`, set `camera_auto_detect=0` and add `dtoverlay=ov9281,cam0`, or
   `cam1` for the other connector.
2. Keep the stock driver from loading: copy `lodestone-ov9282.conf` from the same
   folder to `/etc/modprobe.d/`.
3. Reboot.
4. Load the new driver with `sudo insmod ov9282.ko`. **This is needed after every reboot.**

**Load it only once per boot.** The Pi 5 can't swap camera drivers while it's running, and trying
to can crash the kernel. To change drivers, reboot first. After a kernel update, build the driver
again.

`lodestone-driver`, in the same folder, is a small script that does step 4 with those checks. It
expects a user named `lodestone` and the driver in `/home/lodestone/staged/`.

## 2. Allow real-time priority

Without it, other programs on the Pi can make Lodestone miss frames. Create
`/etc/security/limits.d/lodestone-rt.conf` with this line, using your own user name:

```
lodestone - rtprio 50
```

Log in again, and `ulimit -r` should print 50.

## 3. Add the Pi in Lodestar

Unpack a Lodestar download from the [releases page](https://github.com/MW-0901/lodestone/releases)
and open `lodestar` inside, or [build it](development.md#lodestar) if there's none yet. It needs
WebKitGTK 4.1. Under **Devices**, pick the Pi if it was
found on your network. Otherwise, use **Add over the network**. Lodestar signs in over SSH.

Press **Start**. The first time, this installs Lodestone in `~/.lodestar` on the Pi. After that, Start
offers to update the Pi when your copy of Lodestar has something newer. It never puts an older
version on.

Lodestar updates itself. It asks GitHub for a newer release when it opens, downloads it, checks it
against the release's `SHA256SUMS`, and replaces its own folder when you close it. **About** has a
switch to turn that off, for example during an event.

**Setup guide** in Lodestar has the rest of the steps in order, with a button for each, and checks
off the ones it sees done.

Nothing starts by itself when a Raspberry Pi boots; you start and stop it from Lodestar.

Then run the **Health** test. It checks the driver, camera, real-time priority and temperature.

## 4. Try it with a loose tag

Press **Start in bench mode**, hold up a tag, and open **Camera page**.

Normally Lodestone ignores tags that aren't on the field map, and poses that don't make sense on
the field. Bench mode turns that off: it follows any 36h11 tag, and measures as if that tag were
in the middle of the field. **It's never meant for a robot,** so it ends by itself when Lodestar closes, or when the
robot connects to a match system.

## 5. Set it up for your robot

These are on the camera page, which is also at `http://<address of the Pi>:5800/`:

| Setting | Why |
|---|---|
| Team number or server | Where poses go. Without it they go nowhere |
| Camera mount | Where the camera sits on the robot. If it's wrong, so is every pose |
| Lens calibration | Tag distances and angles depend on it |
| Field layout | Where the tags are. WPILib CSV and JSON and Limelight `.fmap` files can be imported. For a field from before 2026, use the JSON: older CSVs don't say how big the field was |

Settings are saved on the Pi in `~/.config/lodestone/settings.json`.

### Lens calibration

Calibrate again if you change the camera or lens, or touch the focus. You need a ChArUco board, a
chessboard with small markers in its white squares. Boards with 4x4, 5x5 or 6x6 markers from
OpenCV's dictionaries work, or print one with **Board PNG** on the **Calibration** page. Fix it to
something flat and stiff.

1. Press **Start** and show the camera the whole board. Two beeps mean it was recognized.
2. Hold the board in the yellow frame, tilted the way the page says. Once it's still for a moment,
   the page takes the picture by itself and beeps. Go on to the next spot, about 40 times.
3. Read the warnings, if any, then press **Stage these values** and save.

If the board isn't recognized, enter its size on the same page and turn off **Recognize the
board**.

This has only been tested with computer-drawn boards so far, not with a printed one. If you already
have values for your camera and lens, you can enter them instead.

### Camera mount

Measure to the lens from the front left corner of the frame, without bumpers, and up from the floor.
Enter the frame's length and width too, and turn on **Frame size is measured**: poses are of the
robot's center, so half of any error in the frame's size ends up in them.

To have Lodestone measure it, including the angles:

Use the **Camera mount** page with 3 or 4 tags at measured positions. There's an example of the
measurements it needs in `crates/lodestone/mount_rig_example.json`. With `"origin": "front-left"`,
the tags are measured from the same corner: `x` is ahead of the front edge, and `y` is to the left
of the left edge, so tags to the right of it have a negative `y`.

## 6. Several cameras: keep their settings in git

Lodestar can keep the settings of all your cameras in a git repository, such as your robot code. It
needs `git` on your computer.

1. Give each camera its own **Device name** on its page, under **Network**. Lodestar and the
   config folder both use that name.
2. In Lodestar, open **Config** and enter the folder of your repository. Lodestar makes a
   `lodestone-config/` folder from your cameras' settings, on a branch.
3. Merge that branch into `main`, and press **Sync** in the window that comes up.

From then on, cameras follow `main`, and their pages don't let you change settings by accident:

- **To change something**, press **Make changes** on the camera's page. That puts the camera on a
  branch. When it works, press **Save to repository** under **Config**, push the branch, and merge it.
- **To use it on all cameras right away**, like between matches, press **Use on other cameras**.
- **When `main` changes**, Lodestar notices and offers to sync. It never changes a camera by itself.
- **Before a match**, open **Ready for a match?**.

To check the folder in CI, run `lodestone check-config .` in your repository. The details are in
[Config sync](config-sync.md).

## Next

Run the [bench tests](bench-tests.md), then [read the poses](protocol.md) in your robot code.
