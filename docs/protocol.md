# Robot protocol, version 1

The robot runs the NetworkTables 4 server, as every FRC robot does, and Lodestone connects to it.
All topics are under `/lodestone/<name>/`, where `<name>` is the camera's name, `lodestone` unless
you change it.

| Topic | Direction | Type | |
|---|---|---|---|
| [`pose`](#pose) | To the robot | `struct:Pose2d` | The simplest way to get poses |
| [`measurement`](#measurement) | To the robot | `double[]` | The same poses, with how sure Lodestone is |
| [`status`](#status) | To the robot | `double[]` | Frame rate, state and temperature |
| [`robotPose`](#robotpose) | From the robot | `double[]` | Optional; helps find lost tags |

A [UDP copy](#udp-copy) of each measurement usually arrives sooner.

**Units:** meters, radians and microseconds. Poses are the robot's, in WPILib's blue-origin field
coordinates. All times are NetworkTables server time, which is the robot's clock.

Nothing is sent until Lodestone is connected and knows the robot's clock.

## Example

[LodestoneCamera.java](examples/LodestoneCamera.java) is one class to copy into your robot code, for
WPILib 2026. It adds every measurement to your pose estimator with its standard deviations, skips
bad ones, sends `robotPose` back, and says whether the camera is connected and sees tags.

```java
private final SwerveDrivePoseEstimator estimator =
    new SwerveDrivePoseEstimator(kinematics, gyro.getRotation2d(), modulePositions(), new Pose2d());
private final LodestoneCamera front = new LodestoneCamera("front", estimator);

@Override
public void periodic() {
  estimator.update(gyro.getRotation2d(), modulePositions()); // wheels and gyro
  front.update(); // vision, and robotPose back to the camera
}
```

It works with any of WPILib's pose estimators. It has been run against a pretend swerve robot on a
computer, but not on a real robot yet.

## pose

One robot pose for every camera frame that gives one, up to about 354 a second. AdvantageScope can
show it on the field as it is.

The topic's timestamp is when the picture was taken, not when it was sent. It has no standard
deviations, so use `measurement` for a pose estimator.

## measurement

| Index | Field | Meaning |
|---|---|---|
| 0 | version | `1` |
| 1 | seq | Goes up by 1 each time; starts over when Lodestone restarts |
| 2 | captureTimeUs | Middle of the exposure, µs |
| 3 | x | m |
| 4 | y | m |
| 5 | theta | Robot heading, rad |
| 6 | stdDevX | m |
| 7 | stdDevY | m |
| 8 | stdDevTheta | rad |
| 9 | tagCount | How many tags the pose came from |
| 10 | framesAveraged | Always 1 for now |

**Scale up the standard deviations before you use them.** They describe a single frame, and WPILib's
estimator doesn't account for how often measurements come. Each one moves the estimate by
1 / (1 + vision / state) of the difference, where *vision* is the standard deviation you give it and
*state* is the estimator's own, 0.1 unless you change it. Unscaled, 1 cm would move it 91% of the way
on every frame, and wheel odometry would hardly count. The example multiplies x and y by 100, which
makes that 9% a frame, or most of the way in about 30 ms.

**Check poses before using them.** Skip any that are off the field, more than 100 ms old, or more
than 5 ms in the future.

## status

About 10 times a second, whether or not there are tags.

| Index | Field | Meaning |
|---|---|---|
| 0 | version | `1` |
| 1 | state | 0 idle, 1 tracking, 2 coasting, 3 reacquire, 4 sweep |
| 2 | fps | Camera frames in the last second |
| 3 | stripY | Top row of the strip, 0 to 500 |
| 4 | cpuTempC | Processor temperature, °C |

If it stops changing, Lodestone has stopped or lost the connection.

## robotPose

The robot's own best pose, sent every loop once you have one. It's optional. With it, Lodestone
knows where to look when it has lost every tag, instead of searching the whole image.

| Index | Field | Meaning |
|---|---|---|
| 0 | version | `1` |
| 1 | timeUs | When the pose was right, µs |
| 2 | x | m |
| 3 | y | m |
| 4 | theta | rad |

## UDP copy

NetworkTables sends in batches about 5 ms apart, so poses wait up to that long. Lodestone also
sends each measurement right away as one UDP packet, to the robot's address on port **5809**. You
can change the port, or turn this off with 0, in the settings.

| Offset | Size | Field |
|---|---|---|
| 0 | 4 | `LDST` |
| 4 | 1 | Protocol version, `1` |
| 5 | 1 | Length of the camera's name, n |
| 6 | n | The camera's name, ASCII |
| 6 + n | 88 | The 11 values of `measurement`, as little-endian 64-bit floats |

If you read both, each measurement arrives twice. Use whichever comes first, and skip the other by
its `seq` and `captureTimeUs`. UDP packets can get lost, so keep reading NetworkTables too.
