package lodestone.lib;

import java.util.ArrayDeque;
import org.wpilib.math.geometry.Pose2d;
import org.wpilib.math.geometry.Rotation2d;
import org.wpilib.math.linalg.VecBuilder;

/**
 * One camera's unread measurements, whichever way they arrived.
 *
 * <p>Only a measurement captured after all earlier ones gets in. That skips the second copy of
 * each, and late ones. It doesn't need the sequence number, so a camera may restart. Each camera
 * has its own inbox, so a slow camera is never compared with a fast one.
 */
final class Inbox {
  /** Older measurements aren't given out, in seconds. */
  static final double MAX_AGE = 0.1;

  /** How far in the future a capture time may be, in seconds, as the clocks never agree exactly. */
  static final double MAX_AHEAD = 0.005;

  /** More than MAX_AGE of measurements at the highest frame rate. */
  private static final int CAPACITY = 64;

  private final String camera;
  private final ArrayDeque<double[]> unread = new ArrayDeque<>(CAPACITY);
  private double newestCapture = Double.NEGATIVE_INFINITY;
  private double lastGiven = Double.NEGATIVE_INFINITY;

  Inbox(String camera) {
    this.camera = camera;
  }

  /** Keeps a copy of these values if they are a new measurement. {@code now} is in seconds. */
  void offer(double[] values, double now) {
    if (!Protocol.isMeasurement(values)) {
      return;
    }
    double capture = captureTime(values);
    // One wrong time far in the future would otherwise block everything after it.
    if (capture <= newestCapture || capture > now + MAX_AHEAD) {
      return;
    }
    newestCapture = capture;
    if (unread.size() == CAPACITY) {
      unread.remove();
    }
    unread.add(values.clone());
  }

  /** Takes the newest unread measurement and forgets the rest. Null if there is none. */
  LodestoneMeasurement takeNewest(double now) {
    double[] newest = unread.peekLast();
    unread.clear();
    return newest == null || isOld(newest, now) ? null : give(newest);
  }

  /** Takes the oldest unread measurement. Null if there is none. */
  LodestoneMeasurement takeOldest(double now) {
    double[] oldest = unread.poll();
    while (oldest != null && isOld(oldest, now)) {
      oldest = unread.poll();
    }
    return oldest == null ? null : give(oldest);
  }

  private LodestoneMeasurement give(double[] values) {
    double capture = captureTime(values);
    double scale = StdDevs.scale(capture - lastGiven);
    lastGiven = capture;

    double x = values[Protocol.STD_DEV_X];
    double y = values[Protocol.STD_DEV_X + 1];
    double theta = values[Protocol.STD_DEV_X + 2];
    // WPILib applies x and y along the robot's axes, so the larger one has to serve for both.
    double xy = Math.max(x, y);
    return new LodestoneMeasurement(
        camera,
        new Pose2d(
            values[Protocol.X],
            values[Protocol.Y],
            Rotation2d.fromRadians(values[Protocol.THETA])),
        capture,
        VecBuilder.fill(xy * scale, xy * scale, theta * scale),
        VecBuilder.fill(x, y, theta),
        (int) values[Protocol.TAG_COUNT]);
  }

  private static boolean isOld(double[] values, double now) {
    return now - captureTime(values) > MAX_AGE;
  }

  private static double captureTime(double[] values) {
    return values[Protocol.CAPTURE_TIME_US] / 1e6;
  }
}
