package lodestone.lib;

import java.util.List;
import java.util.Random;
import org.wpilib.fields.Field;
import org.wpilib.fields.FieldTag;
import org.wpilib.fields.Fields;
import org.wpilib.math.geometry.Pose2d;
import org.wpilib.math.geometry.Pose3d;
import org.wpilib.math.geometry.Transform3d;
import org.wpilib.networktables.DoubleArrayPublisher;
import org.wpilib.networktables.NetworkTableInstance;
import org.wpilib.networktables.PubSubOption;
import org.wpilib.networktables.StructArrayPublisher;
import org.wpilib.networktables.StructPublisher;
import org.wpilib.system.Timer;

/**
 * A pretend camera for simulation. A {@link LodestoneCamera} with the same name in the same program
 * reads it like a real one.
 *
 * <p>It sees the tags that a real one would from the robot's true pose, and gives no measurements
 * while there are none. It doesn't know about robots or field parts that block the view.
 *
 * <p>For AdvantageScope's 3D field, it publishes the camera's pose and the tags it sees, as {@code
 * /lodestone/<name>/sim/camera} and {@code /lodestone/<name>/sim/tags}.
 */
public final class LodestoneCameraSim implements AutoCloseable {
  private static final double STATUS_PERIOD = 0.1;

  private final Transform3d robotToCamera;
  private final DoubleArrayPublisher measurements;
  private final DoubleArrayPublisher statuses;
  private final StructPublisher<Pose3d> cameraPose;
  private final StructArrayPublisher<Pose3d> tagPoses;
  private final Random random = new Random();

  private SimLens lens = SimLens.fromHorizontalFov(Math.toRadians(80));
  private List<FieldTag> fieldTags = Field.loadField(Fields.DEFAULT_FIELD).getTags();
  private List<Integer> visible = List.of();
  private boolean blocked;
  private double sequence;
  private double lastStatus = Double.NEGATIVE_INFINITY;
  private int framesSinceStatus;

  /**
   * Makes a pretend camera, on WPILib's default field and with an 80 degree lens.
   *
   * @param name the name the robot code expects
   * @param robotToCamera where the camera is on the robot: from the middle of the robot on the
   *     floor, with +X forward, +Y left and +Z up. A negative pitch looks up.
   */
  public LodestoneCameraSim(String name, Transform3d robotToCamera) {
    this.robotToCamera = robotToCamera;
    NetworkTableInstance nt = NetworkTableInstance.getDefault();
    measurements = publish(nt, Protocol.topic(name, "measurement"));
    statuses = publish(nt, Protocol.topic(name, "status"));
    cameraPose = nt.getStructTopic(Protocol.topic(name, "sim/camera"), Pose3d.struct).publish();
    tagPoses = nt.getStructArrayTopic(Protocol.topic(name, "sim/tags"), Pose3d.struct).publish();
  }

  private static DoubleArrayPublisher publish(NetworkTableInstance nt, String topic) {
    return nt.getDoubleArrayTopic(topic)
        .publish(PubSubOption.SEND_ALL, PubSubOption.KEEP_DUPLICATES);
  }

  /**
   * Uses another field's tags.
   *
   * @param field the field, for example from {@code Field.loadField}
   */
  public void setField(Field field) {
    fieldTags = field.getTags();
  }

  /**
   * Uses another lens.
   *
   * @param degrees how much it sees from left to right; 80 unless you call this
   */
  public void setHorizontalFov(double degrees) {
    lens = SimLens.fromHorizontalFov(Math.toRadians(degrees));
  }

  /**
   * Blocks the camera's view, to try driving without vision.
   *
   * @param blocked true to see no tags at all
   */
  public void setBlocked(boolean blocked) {
    this.blocked = blocked;
  }

  /**
   * The tags in the last picture.
   *
   * @return their IDs; often empty
   */
  public List<Integer> getVisibleTags() {
    return visible;
  }

  /**
   * Takes one pretend picture. Call it once per loop, from {@code simulationPeriodic}.
   *
   * @param truePose where the simulated robot really is, not where the pose estimator thinks it is
   */
  public void update(Pose2d truePose) {
    double now = Timer.getMonotonicTimestamp();
    Pose3d camera = new Pose3d(truePose).transformBy(robotToCamera);
    SimLens.Frame frame = lens.look(camera, blocked ? List.of() : fieldTags);
    visible = frame.tags().stream().map(t -> t.tag().getID()).toList();
    cameraPose.set(camera);
    tagPoses.set(frame.tags().stream().map(t -> t.tag().getPose()).toArray(Pose3d[]::new));

    framesSinceStatus++;
    if (now - lastStatus >= STATUS_PERIOD) {
      double fps = framesSinceStatus / (now - lastStatus);
      double state = visible.isEmpty() ? 4 : 1; // sweep or tracking
      statuses.set(new double[] {Protocol.VERSION, state, fps, Math.floor(frame.stripTop()), 50});
      lastStatus = now;
      framesSinceStatus = 0;
    }
    if (!visible.isEmpty()) {
      measure(truePose, frame.tags(), now);
    }
  }

  /** Sends the true pose with noise, which grows with distance as Lodestone expects it to. */
  private void measure(Pose2d truePose, List<SimLens.Seen> tags, double now) {
    double weights = 0;
    double distance = 0;
    for (SimLens.Seen tag : tags) {
      double d = tag.distance();
      double one = 0.01 + 0.008 * d + 0.004 * d * d;
      weights += 1 / (one * one);
      distance += d / (one * one);
    }
    distance /= weights;
    double xy = Math.max(1 / Math.sqrt(weights), 0.01);
    double theta = Math.max((0.01 + 0.004 * distance) / Math.sqrt(tags.size()), 0.005);
    measurements.set(
        new double[] {
          Protocol.VERSION,
          sequence++,
          now * 1e6,
          truePose.getX() + xy * random.nextGaussian(),
          truePose.getY() + xy * random.nextGaussian(),
          truePose.getRotation().getRadians() + theta * random.nextGaussian(),
          xy,
          xy,
          theta,
          tags.size(),
          1
        });
  }

  /** Stops the camera, as if it was unplugged. */
  @Override
  public void close() {
    measurements.close();
    statuses.close();
    cameraPose.close();
    tagPoses.close();
  }
}
