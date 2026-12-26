package lodestone.lib;

/**
 * Turns the standard deviation of one picture into one for WPILib's pose estimators.
 *
 * <p>WPILib moves its estimate by 1 / (1 + vision / state) of the difference for each measurement,
 * however often they come. So a camera with twice the frame rate would pull twice as hard, though
 * its pictures, taken milliseconds apart, are mostly wrong in the same way.
 *
 * <p>WPILib's state standard deviation can be read as how far the wheels and gyro drift in the
 * first second. A Kalman filter with that drift, and with camera errors that stay alike for
 * CORRELATION seconds, settles at a gain of
 *
 * <pre>state * dt / (frame * sqrt(2 * CORRELATION))</pre>
 *
 * where dt is the time between measurements. WPILib's gain is about the same when
 *
 * <pre>vision = frame * sqrt(2 * CORRELATION) / dt</pre>
 *
 * This doesn't need the state standard deviation, so the estimator's own setting keeps its
 * meaning: twice as large follows the cameras twice as fast.
 */
final class StdDevs {
  /**
   * How long a camera's error stays alike, in seconds. A guess for a robot that drives.
   *
   * <p>With the robot and the tag still, nearly all of the noise is new in every picture: 212,000
   * poses of a tag 1.5 m away came to 0.002 s. But Lodestone's standard deviations also cover errors
   * of the lens calibration, the mount and the field, which stay alike until the robot has moved a
   * bit. Those don't show in a still recording, so using 0.002 s would trust the camera too much.
   */
  static final double CORRELATION = 0.05;

  /**
   * The longest gap that counts, in seconds. Without a limit, the first picture after a gap would
   * move the estimate nearly all the way, even if it's a bad one. A guess: the frame time of a
   * camera slower than any Lodestone should be.
   */
  static final double LONGEST_GAP = 0.02;

  private StdDevs() {}

  /**
   * What to multiply the standard deviations of one picture by.
   *
   * @param gap seconds since the last measurement from the same camera; may be infinite
   */
  static double scale(double gap) {
    return Math.sqrt(2 * CORRELATION) / Math.min(gap, LONGEST_GAP);
  }
}
