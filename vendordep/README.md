# LodestoneLib

Reads [Lodestone](../README.md) cameras in Java robot code. For WPILib 2027 (Java 25) and cameras
that use protocol version 2.

Add it in VS Code with *WPILib: Manage Vendor Libraries*, *Install new libraries (online)* and this
address:

    https://raw.githubusercontent.com/MW-0901/lodestone/maven/LodestoneLib.json

It has the same version as Lodestone, and each release adds one.

## Using it

Make one `LodestoneCamera` for each camera, with the name from its settings, and give its newest
measurement to your pose estimator every loop:

```java
private final LodestoneCamera front = new LodestoneCamera("front");

@Override
public void robotPeriodic() {
  poseEstimator.update(gyroAngle(), modulePositions());

  front.getLatest().ifPresent(m -> {
    poseEstimator.addVisionMeasurement(m.pose(), m.timestamp(), m.stdDevs());
    seenTag = true;
  });
  if (seenTag) {
    front.sendRobotPose(poseEstimator.getEstimatedPosition());
  }
}
```

There's no field layout, camera position or time offset to set up: the camera already sends the
robot's pose, in WPILib 2027's field coordinates and the robot's clock.

| | |
|---|---|
| `getLatest()` | The newest measurement you haven't had yet: pose, timestamp, standard deviations, tag count and camera name |
| `getAllUnread()` | All of them, oldest first, for logging or your own filter. Use one or the other |
| `sendRobotPose(pose)` | Optional. Helps the camera find tags again after losing them all. **Only call it once the pose is really known**, or the camera looks in the wrong place |
| `isConnected()` | Whether the camera has been heard from in the last half second |
| `getStatus()` | What it's doing, its frame rate and its temperature. Empty if it isn't connected |

The dashboard shows an alert while a camera is disconnected, or if the camera and the library need
different protocol versions. Measurements over 0.1 s old aren't given out.

**With several cameras**, add the measurement with the oldest timestamp first. WPILib's estimator
drops corrections that are newer than the one being added, so a slow camera takes away from a fast
one.

## Standard deviations

Pass `stdDevs()` on as they are. There's nothing to multiply them by.

The camera says how far off one picture may be. That's too small for WPILib's estimator, which moves
by 1 / (1 + vision / state) of the difference for *each* measurement, however often they come. So
`stdDevs()` are larger, by about 0.32 divided by the seconds since the last measurement you were
given: 63 times in a 5 ms loop, 16 times at 50 Hz or slower. The camera's own numbers are in
`frameStdDevs()`.

This is how long the estimate then takes to follow 63% of a difference, with WPILib's estimator in a
5 ms loop. *State* is the estimator's own standard deviation, 0.1 unless you change it.

| State | One picture | Camera at 50 Hz | 120 Hz | 200 Hz | 354 Hz |
|---|---|---|---|---|---|
| 0.1 | 1 cm | 45 ms | 40 ms | 35 ms | 40 ms |
| 0.1 | 3 cm | 105 ms | 100 ms | 100 ms | 100 ms |
| 0.35 | 1 cm | 5 ms | 15 ms | 15 ms | 15 ms |
| 0.35 | 3 cm | 25 ms | 30 ms | 30 ms | 35 ms |

**What this fixes:** the frame rate and missed loops no longer change how strongly vision pulls, and
tags that are far away count for less.

**What it can't fix:**

- **A large state standard deviation.** It says how far wheels and gyro drift in the first second.
  At 0.35 m, the estimate nearly copies the camera, noise included. If the pose jitters, lower that
  number first. The same goes for heading: 0.1 rad is far more than a good gyro drifts, so try 0.01.
- **An error that stays**, such as a camera mounted a bit off. No standard deviation removes it.
- **A wrong pose.** One picture can correct 39% of a difference at a state of 0.1 and 1 cm, and 69%
  at 0.35.

Two numbers in it are guesses, not measurements: a camera's error stays alike for 50 ms, and gaps
over 20 ms count as 20 ms. Both are in [`StdDevs.java`](src/main/java/lodestone/lib/StdDevs.java).

## Simulation

`LodestoneCameraSim` is a pretend camera. It works out which tags a real one would see from where the
simulated robot is, and gives no measurements while there are none:

```java
// 30 cm ahead of the robot's middle and 50 cm up, looking up by 15 degrees
private final LodestoneCameraSim frontSim =
    new LodestoneCameraSim(
        "front",
        new Transform3d(0.3, 0, 0.5, new Rotation3d(0, Math.toRadians(-15), 0)));

@Override
public void simulationPeriodic() {
  frontSim.update(trueRobotPose()); // where the simulated robot really is
}
```

To see it in AdvantageScope's 3D field, drag `/lodestone/front/sim/tags` onto your robot's pose as a
**Vision Target**, which draws a line to each tag in view. `/lodestone/front/sim/camera` is where the
camera is. Use AdvantageScope 2027: older ones expect WPILib's old field coordinates.

It follows Lodestone's own rules: a tag has to be fully in the picture, within 6 m, and turned no more
than 75 degrees away. Only tags that fit in one strip of 300 rows count together. Noise grows with
distance.

| | |
|---|---|
| `setHorizontalFov(degrees)` | For another lens. 80 degrees unless you set it |
| `setField(field)` | For another field. WPILib's default unless you set it |
| `setBlocked(true)` | To drive without vision |
| `getVisibleTags()` | The IDs of the tags in the last picture |

It doesn't know about robots and field parts in the way, blur, or light. It takes one picture for each
loop, so it's slower than a real camera.

## Building

Needs JDK 25 or newer.

    ./gradlew build      # compiles and runs the tests
    ./gradlew publish    # writes build/site, the files to host

The version is in `LodestoneLib.json`. This folder is under the [MIT license](LICENSE), unlike the
rest of Lodestone, so robot code can use it freely.
