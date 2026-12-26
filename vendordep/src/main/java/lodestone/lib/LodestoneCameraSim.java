package lodestone.lib;

import java.util.Random;
import org.wpilib.math.geometry.Pose2d;
import org.wpilib.networktables.DoubleArrayPublisher;
import org.wpilib.networktables.NetworkTableInstance;
import org.wpilib.networktables.PubSubOption;
import org.wpilib.system.Timer;

/**
 * A pretend camera for simulation. A {@link LodestoneCamera} with the same name in the same program
 * reads it like a real one.
 *
 * <p>It always sees two tags, wherever the robot is, unless you call {@link #setTagsVisible}.
 */
public final class LodestoneCameraSim implements AutoCloseable {
  private static final double STATUS_PERIOD = 0.1;

  // Made-up but typical noise of one picture, in meters and radians.
  private static final double STD_DEV_XY = 0.01;
  private static final double STD_DEV_THETA = 0.005;

  private final DoubleArrayPublisher measurements;
  private final DoubleArrayPublisher statuses;
  private final Random random = new Random();

  private boolean tagsVisible = true;
  private double sequence;
  private double lastStatus = Double.NEGATIVE_INFINITY;
  private int framesSinceStatus;

  /**
   * Makes a pretend camera.
   *
   * @param name the name the robot code expects
   */
  public LodestoneCameraSim(String name) {
    NetworkTableInstance nt = NetworkTableInstance.getDefault();
    measurements = publish(nt, Protocol.topic(name, "measurement"));
    statuses = publish(nt, Protocol.topic(name, "status"));
  }

  private static DoubleArrayPublisher publish(NetworkTableInstance nt, String topic) {
    return nt.getDoubleArrayTopic(topic)
        .publish(PubSubOption.SEND_ALL, PubSubOption.KEEP_DUPLICATES);
  }

  /**
   * Takes one pretend picture. Call it once per loop, from {@code simulationPeriodic}.
   *
   * @param truePose where the simulated robot really is, not where the pose estimator thinks it is
   */
  public void update(Pose2d truePose) {
    double now = Timer.getMonotonicTimestamp();
    framesSinceStatus++;
    if (now - lastStatus >= STATUS_PERIOD) {
      double fps = framesSinceStatus / (now - lastStatus);
      double state = tagsVisible ? 1 : 4; // tracking or sweep
      statuses.set(new double[] {Protocol.VERSION, state, fps, 0, 50});
      lastStatus = now;
      framesSinceStatus = 0;
    }
    if (tagsVisible) {
      measurements.set(
          new double[] {
            Protocol.VERSION,
            sequence++,
            now * 1e6,
            truePose.getX() + STD_DEV_XY * random.nextGaussian(),
            truePose.getY() + STD_DEV_XY * random.nextGaussian(),
            truePose.getRotation().getRadians() + STD_DEV_THETA * random.nextGaussian(),
            STD_DEV_XY,
            STD_DEV_XY,
            STD_DEV_THETA,
            2,
            1
          });
    }
  }

  /**
   * Sets whether the camera can see tags. It can until you call this.
   *
   * @param visible false to try driving without vision
   */
  public void setTagsVisible(boolean visible) {
    tagsVisible = visible;
  }

  /** Stops the camera, as if it was unplugged. */
  @Override
  public void close() {
    measurements.close();
    statuses.close();
  }
}
