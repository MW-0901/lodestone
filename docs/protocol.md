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

## pose

One robot pose for every camera frame that gives one, up to about 354 a second. AdvantageScope can
show it on the field as it is.

The topic's timestamp is when the picture was taken, not when it was sent. Give that to WPILib's
pose estimator. In Java:

```java
StructSubscriber<Pose2d> poses = NetworkTableInstance.getDefault()
    .getStructTopic("/lodestone/lodestone/pose", Pose2d.struct)
    .subscribe(new Pose2d(), PubSubOption.sendAll(true), PubSubOption.pollStorage(50));

// Every loop. readQueue gives every pose since the last loop, not only the newest.
for (var p : poses.readQueue()) {
    estimator.addVisionMeasurement(p.value, p.serverTime * 1e-6);
}
```

This example hasn't been run on a robot yet.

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

**Scale up the standard deviations before you use them.** They describe a single frame. WPILib's
estimator gives every measurement the same weight however often they come, so 350 a second would
drown out odometry. Multiply them by a number you tune on your robot.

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
