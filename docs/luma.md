# Luma P2

**Not tried on a real Luma yet.** The image has only been started in an emulator, with a pretend
camera. Keep PhotonVision's image at hand, so that you can go back.

The image is Raspberry Pi OS Lite with Lodestone, its camera driver, and a service that starts it
when the camera gets power. Wi-Fi and Bluetooth are off.

## Flash it

**Everything on the camera is erased**, so back up its settings and calibration first. This works from
Lodestar on Windows, Linux and macOS, with nothing else to install.

1. Unplug the Luma's power, including Ethernet if it's powered that way.
2. Connect your computer to the Luma's USB-C flash port.
3. In Lodestar, open **Flash a Luma**. The Luma shows up by itself.
4. Press **Flash…**, then **Erase the Luma and write Lodestone**. Your computer asks for permission,
   maybe twice: to talk to the Luma, and to write to it. On Windows, the first time also installs
   Raspberry Pi's USB driver.
   If Windows offers to format a drive, cancel that.
5. When Lodestar says it's done, unplug USB-C and power the Luma.

Lodestar downloads the image for its own version from GitHub, about 0.8 GB, and keeps it for the next
Luma. Without internet, get `lodestone-VERSION-luma.img.xz` from the
[release](https://github.com/MW-0901/lodestone/releases) beforehand, and pick **Use an image file**.

The page also lists USB drives and SD cards. Drives this computer is using aren't offered. Raspberry
Pi's own [rpiboot](https://github.com/raspberrypi/usbboot) starts the Luma's storage, and comes with
Lodestar. If a Raspberry Pi 5 has an SSD too, Lodestar asks which one to erase.

### Without Lodestar

These are [Luma's own steps](https://docs.luma.vision/p2/flashing/), with another image, on any system.
Install rpiboot and [Raspberry Pi Imager](https://www.raspberrypi.com/software/). Connect the Luma as
above, and run `sudo rpiboot`. In Imager, choose **No filtering** as the device, **Use custom** and the
image as the system, and the drive called `mmcblk0` as the storage. Skip Imager's own settings.

## Make the image yourself

On x86-64 Linux with podman and qemu-user-static:

```sh
tools/device-build/build.sh     # Lodestone itself
tools/device-image/build.sh     # target/image/lodestone.img, in about 2 minutes
```

The source of Raspberry Pi OS's own programs is at https://archive.raspberrypi.com/debian and
https://deb.debian.org/debian.

## First start

The first start takes longer, because it makes room for recordings. Then add it in Lodestar with **Add
over the network**:

| | |
|---|---|
| Address | `lodestone.local` |
| Username | `lodestone` |
| Password | `lodestone` |

**Change the password** if anyone else can reach the camera. Sign in with SSH, and run
`sudo mount -o remount,rw /`, then `passwd`, then `sudo reboot`. Lodestar keeps working, because it uses a key of its own after the first time.

With more than one camera, set them up one at a time, and give each its own **Device name**.

Lodestone starts by itself from then on. **Stop** in Lodestar lasts until the next time it gets power.

## Pulling the plug

Switch the robot off whenever you like: there's nothing to shut down.

| Partition | | Holds |
|---|---|---|
| Boot | Read-only | The kernel and `config.txt` |
| System | Read-only | Raspberry Pi OS and the camera driver |
| `/home` | Writable, and as big as the storage allows | Lodestone, its settings and recordings, the camera's SSH key |

- **Settings:** a change is on the disk when the page says it's saved. If the power goes halfway through
  a branch switch or a sync, the camera starts with what it had before.
- **Recordings:** you lose about the last 2 seconds.
- **System logs** are kept in memory, so they're gone.

To change the system itself, such as a fixed IP address or a package, first run
`sudo mount -o remount,rw /`. For `config.txt`, use `/boot/firmware` instead of `/`. Restart when you're
done, and it's read-only again.

## Try the image without a Luma

`tools/device-image/test/run.sh` starts it in QEMU. The kernel, the system and the camera driver are
the image's own. The camera is a pretend OV9281 that sees a moving AprilTag. Its page is at
http://127.0.0.1:5800, and SSH is on port 2222.

It can't show how the Luma's storage behaves when it loses power, how fast Lodestone is, how the real sensor times its
strip, or anything about the Luma's own board: the camera's connector, storage, fan, lights and power.

`tools/device-image/test/check.sh` starts it, checks that Lodestone finds the tag, and stops it. GitHub
does that for every release.
