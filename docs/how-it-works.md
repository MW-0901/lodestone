# How it works

The OV9281 takes longer to read an image the more rows it has. A full 1280×800 image runs at about
144 fps; a strip of 300 rows runs at about 354. Lodestone reads the strip and keeps it on the tags.

## One frame

A frame lasts 2.83 ms. For each one, Lodestone:

1. **Finds tags** in the strip with NAPA, and shifts their corners to where they are in the full
   image.
2. **Solves a pose** from each tag. With several tags, a solution from all of them together is used
   to throw out bad ones, and the rest are averaged, trusting the surer ones more.
3. **Checks it** against the last few frames. A pose that jumps is held back, and it takes three
   frames that agree to start again from somewhere new.
4. **Sends it** over UDP and NetworkTables, with the time of the middle of the exposure.
5. **Moves the strip** to where the tags will be next.

Sending comes before everything that can wait.

### One far tag

A tag's own angle is the least certain thing about it, and past about 3 m that moves the pose by many
centimeters from frame to frame. If the robot sends its pose, Lodestone can take the heading from it
instead, and only work out the position. That's steadier, and gives a pose where the tag alone is
too unclear. But an error in the robot's heading then moves the position too, by 9 cm for 1° at 5 m,
and averaging doesn't remove it.

**Heading for a far tag**, on the **Pipeline tuning** page, says what to do with that position:

- `record`, the default: only save it in recordings. `lodestone report` puts it next to the normal
  pose, by distance, so you can see whether it would help on your robot.
- `use`: send it when the only tag in view is over 3 m away, or when there would be no pose.
- `off`: don't work it out.

It's never used if the tag itself disagrees with the robot's heading by more than 5°, and the robot
isn't told anything about its heading. It has only been tried in simulation so far.

## Following tags

| State | What the strip does |
|---|---|
| Tracking | Follows the tags it sees, allowing for how fast they move in the image |
| Coasting | A tag just vanished: stays with it for a few frames |
| Reacquire | Goes where the robot's pose says a tag should be |
| Sweep | Searches the whole image, in five positions |

Sometimes a second tag is in view, but too far above or below the first for one strip to hold both.
With **Alternate between tags** on (**Pipeline tuning** page, off by default), the strip then looks
at the two places in turn, a frame each, so each is seen about 177 times a second. Lodestone works
out where the second tag is from its pose, the field layout and the camera's calibration. It only
bothers with tags that look at least half as big as the biggest one it follows, and if it doesn't
get a good pose there in 3 frames, it stops trying for half a second.

On a real camera this costs no frames and no latency: 354 fps and 4.0 ms from exposure to pose, on
or off. Only one of the two tags in that test was real, the other was drawn into the camera's
pictures, so how much it improves poses isn't known yet.

If the robot sends its own pose back, Lodestone uses it to find tags again sooner. See
[robotPose](protocol.md#robotpose).

## Knowing where the strip was

The camera doesn't say where the strip was for a frame. Lodestone works it out by comparing the
time each move finished being sent with the frame's timestamp. Frames too close to call are
dropped. Being wrong by one search step moves a tag 125 rows, so this has to be right.

The driver can apply moves in three ways, called hold modes. When a move takes effect was measured
on two cameras, in microseconds after it was sent:

| Hold mode | Time to send | Camera 1 | Camera 2 | Misplaced when badly timed |
|---|---|---|---|---|
| 0: plain write | 0.86 ms | −373 | about −20 | 54 of 3,563 frames |
| 1: hold register | 1.66 ms | −783 | −424 | 44 of 3,575 frames |
| **2: group launch (default)** | 2.06 ms | 111 | 102 | **0 of 3,561 frames** |

The last column is from camera 2, with moves sent at random moments. Mode 2 takes the longest to
send, but it's the only one that behaved the same on both cameras.

Mode 2 has one catch: the camera keeps a move aside until the next frame starts, and starting
another one before then cancels it. Lodestone waits for each move to take effect before it sends
the next.

The [Strip timing test](bench-tests.md#strip-timing) checks all this on your own camera.

## Speed

Measured on a Raspberry Pi 5 at its stock 2.4 GHz in December 2026, with a real camera and one tag:

| | Typical | Slowest 1% |
|---|---|---|
| Frame rate | 354 fps, none missed | |
| Work per frame, following a still tag | 0.19 ms | 0.22 ms |
| Work per frame, searching (includes moving the strip) | 2.2 ms | 2.3 ms |
| Finding a lost tag again | 20 ms | 26 ms (slowest of 40) |

How long after the exposure a pose arrives at another computer over Ethernet, measured with
recorded images of a tag:

| | Typical | Slowest 1% |
|---|---|---|
| NetworkTables | 4.1 ms | 7.2 ms |
| UDP | 1.7 ms | 2.5 ms |

Not measured yet: how accurate the poses are, and anything on a moving robot.

### What slows it down

- **Other programs, without real-time priority.** With the Pi's other cores fully busy, an earlier
  version dropped 0.29% of frames without it, and none with it.
- **Heavy memory use on other cores**, such as a lens calibration. Don't do that during a match.
