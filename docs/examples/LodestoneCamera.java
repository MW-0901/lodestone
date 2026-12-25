import edu.wpi.first.math.VecBuilder;
import edu.wpi.first.math.estimator.PoseEstimator;
import edu.wpi.first.math.geometry.Pose2d;
import edu.wpi.first.math.geometry.Rotation2d;
import edu.wpi.first.networktables.DoubleArrayPublisher;
import edu.wpi.first.networktables.DoubleArraySubscriber;
import edu.wpi.first.networktables.NetworkTableInstance;
import edu.wpi.first.networktables.NetworkTablesJNI;
import edu.wpi.first.networktables.PubSubOption;
import edu.wpi.first.networktables.TimestampedDoubleArray;

/**
 * Feeds one Lodestone camera into a WPILib pose estimator, and tells the camera where the robot is.
 * Make one per camera, and share the estimator. For WPILib 2026.
 */
public final class LodestoneCamera {
  // How much slower than a single frame to trust vision. Tune these on your robot: raise them if
  // the pose jitters, and lower them if it's slow to correct after a hit. Heading is higher because
  // the gyro is already good at it.
  private static final double XY_SCALE = 100;
  private static final double HEADING_SCALE = 1000;

  private static final double MAX_AGE = 0.1; // seconds
  private static final double MAX_FUTURE = 0.005; // seconds
  private static final double FIELD_LENGTH = 16.54; // meters
  private static final double FIELD_WIDTH = 8.07; // meters

  private final PoseEstimator<?> estimator;
  private final DoubleArraySubscriber measurements;
  private final DoubleArraySubscriber status;
  private final DoubleArrayPublisher robotPose;
  private boolean hasPose;

  /**
   * @param name the camera's name in Lodestar
   * @param estimator the drivetrain's, such as a SwerveDrivePoseEstimator
   */
  public LodestoneCamera(String name, PoseEstimator<?> estimator) {
    this.estimator = estimator;
    var table = NetworkTableInstance.getDefault().getTable("lodestone").getSubTable(name);
    // Every measurement, not only the newest, with room for a slow loop
    measurements =
        table
            .getDoubleArrayTopic("measurement")
            .subscribe(
                new double[0],
                PubSubOption.sendAll(true),
                PubSubOption.keepDuplicates(true),
                PubSubOption.periodic(0.005),
                PubSubOption.pollStorage(100));
    status = table.getDoubleArrayTopic("status").subscribe(new double[0]);
    robotPose = table.getDoubleArrayTopic("robotPose").publish(PubSubOption.sendAll(true));
  }

  /** Call this every loop, right after the estimator's own update with the gyro and wheels. */
  public void update() {
    double now = NetworkTablesJNI.now() * 1e-6;
    for (TimestampedDoubleArray m : measurements.readQueue()) {
      addMeasurement(m.value, now);
    }
    if (hasPose) {
      // Wheel odometry, gyro and vision together: where Lodestone looks if it loses every tag
      Pose2d p = estimator.getEstimatedPosition();
      robotPose.set(
          new double[] {
            1, NetworkTablesJNI.now(), p.getX(), p.getY(), p.getRotation().getRadians()
          });
    }
  }

  private void addMeasurement(double[] v, double now) {
    if (v.length < 11 || v[0] != 1) {
      return; // a version of the protocol that this code doesn't know
    }
    double time = v[2] * 1e-6;
    double x = v[3];
    double y = v[4];
    boolean onField = x >= 0 && x <= FIELD_LENGTH && y >= 0 && y <= FIELD_WIDTH;
    if (!onField || now - time > MAX_AGE || time - now > MAX_FUTURE) {
      return;
    }
    var pose = new Pose2d(x, y, new Rotation2d(v[5]));
    if (!hasPose) {
      estimator.resetPose(pose); // start from the first fix instead of creeping toward it
      hasPose = true;
      return;
    }
    var stdDevs =
        VecBuilder.fill(v[6] * XY_SCALE, v[7] * XY_SCALE, v[8] * HEADING_SCALE);
    estimator.addVisionMeasurement(pose, time, stdDevs);
  }

  /** Call this when you set the estimator's pose yourself, such as at the start of auto. */
  public void poseWasSet() {
    hasPose = true;
  }

  /** Whether the camera is running and connected. It reports about 10 times a second. */
  public boolean isConnected() {
    var s = status.getAtomic();
    return s.timestamp != 0 && NetworkTablesJNI.now() - s.timestamp < 500_000;
  }

  /** Whether the camera sees tags right now. */
  public boolean isTracking() {
    double[] s = status.get();
    return isConnected() && s.length > 1 && s[1] == 1;
  }
}
