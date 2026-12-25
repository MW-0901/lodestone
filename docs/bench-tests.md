# Bench tests

Lodestar has a screen for each test. It runs the test on the device, compares the numbers with
limits, and keeps every result under **Bench results**.

Most tests need the camera to themselves, so press **Stop** first. Tests run whatever version is
on the device. After updating Lodestar, press **Start** once to update the device too.

"Worth a look" marks something that isn't a failure but could turn into one.

| Test | Set up | Passes when |
|---|---|---|
| [Health](#health) | Nothing | The board, driver and camera are right |
| [Capture speed](#capture-speed) | Nothing | At least 350 fps, with no frames missed or damaged |
| [Strip timing](#strip-timing) | A still scene with some detail | Every frame's strip position is right |
| [Field of view](#field-of-view) | A tag to tilt by hand | The focal length is within 10% of the calibration |
| [Tag recovery](#tag-recovery) | A still tag | The tag is always found again, typically within 30 ms |
| [Robot connection](#robot-connection) | A tag in view | No poses are lost, typically arriving within 25 ms |

## Health

Checks the board, driver, camera, real-time priority and temperature. It changes nothing, and it's
the only test that also works while Lodestone is running.

- **Driver not loaded:** load it, as after every reboot. See [Setup](setup.md#1-install-the-camera-driver).
- **Stock driver loaded:** the blacklist file is missing. Add it and reboot.
- **Real-time not allowed:** Lodestone works, but can miss frames when the Pi is busy. See
  [Setup](setup.md#2-allow-real-time-priority).

## Capture speed

Reads frames for 5 seconds while moving the strip, and counts any that go missing. It doesn't look
for tags. If it fails, check the camera cable, and that nothing else is keeping the Pi busy.

## Strip timing

The camera never says where the strip was for a frame, so Lodestone works it out from when each
move was sent. If that's wrong, the pose is wrong too, by a lot.

The test moves the strip between two positions and checks what each frame really shows. It moves
at random moments, at the moments Lodestone would pick, and on one frame after another, as it does
when searching for a tag. Any detailed, still scene works, such as a tag in decent light.

- **At the wrong position, or torn:** don't use this camera on a robot until that's fixed.
- **Moves take effect / If a move is badly timed, "worth a look":** the timing Lodestone assumes
  doesn't fit this camera. Check that the strip move hold mode on the camera page is 2. See
  [How it works](how-it-works.md#knowing-where-the-strip-was).

## Field of view

Roughly checks the lens calibration without a calibration board. A tag is square, so the way it
looks when tilted shows how wide the camera sees. Hold a flat tag about half a meter away, press
**Run**, and slowly tilt it about 45° left, right, up and down. It stops after 25 seconds, or
sooner if it has seen enough.

- **Not tilted enough ways:** tilt further, more slowly, and keep the whole tag in view.
- **Focal length too far off:** the calibration is probably from another camera or lens.
  Calibrate again.

Passing doesn't mean the calibration is good, only that it isn't badly wrong.

## Tag recovery

Times how long a lost tag takes to be found. You don't have to cover the tag: Lodestone blinds the
camera 40 times by turning the exposure almost off, until the strip has given up and started
searching. Then it turns the exposure back up and waits for a pose.

- **"There's no tag in clear view":** move the tag closer, or add light.
- **"It's too bright to hide the tag":** try in less light.
- **Not always found, or slow:** the tag may be small or dim. Test again closer up.

## Robot connection

Your computer stands in for the robot for 10 seconds, and checks every pose that arrives: none
lost, the right times and values, and how long each took over NetworkTables and UDP.

- **Couldn't reach this computer:** a firewall on your computer is the usual cause.
- **Occasional long delays:** try again with both on Ethernet. Wi-Fi often adds tens of
  milliseconds.

It doesn't check your team number, the robot's network or a real robot controller.

## Without Lodestar

The device's own program can run the tests too. Add `--json` for output that programs can read.

```sh
~/.lodestar/lodestone doctor                       # Health
~/.lodestar/lodestone capture --sweep --seconds 5  # Capture speed
~/.lodestar/lodestone strip-timing
~/.lodestar/lodestone field-of-view
~/.lodestar/lodestone tag-recovery
```
