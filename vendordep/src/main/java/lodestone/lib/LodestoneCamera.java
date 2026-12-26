package lodestone.lib;

import java.util.ArrayList;
import java.util.List;
import java.util.Optional;
import org.wpilib.math.geometry.Pose2d;
import org.wpilib.networktables.DoubleArrayPublisher;
import org.wpilib.networktables.DoubleArraySubscriber;
import org.wpilib.networktables.NetworkTableInstance;
import org.wpilib.networktables.PubSubOption;
import org.wpilib.system.Timer;
import org.wpilib.util.Alert;

/**
 * A Lodestone camera. Make one for each camera, and call {@link #getLatest} once per loop.
 *
 * <pre>{@code
 * LodestoneCamera front = new LodestoneCamera("front");
 *
 * front.getLatest().ifPresent(
 *     m -> estimator.addVisionMeasurement(m.pose(), m.timestamp(), m.stdDevs()));
 * }</pre>
 *
 * <p>Nothing here waits for the network. An alert shows on the dashboard while the camera is
 * disconnected, or needs an update to work with this library.
 */
public final class LodestoneCamera implements AutoCloseable {
  /** Cameras send their status about 10 times a second. */
  private static final double DISCONNECTED_AFTER = 0.5;

  private static final PubSubOption[] EVERY_VALUE = {
    PubSubOption.SEND_ALL,
    PubSubOption.KEEP_DUPLICATES,
    PubSubOption.pollStorage(100),
    PubSubOption.periodic(0.005)
  };

  /**
   * Shared by all cameras, so it also serves as the lock for all of them: reading it for one
   * camera fills the others' inboxes.
   */
  private static final UdpSocket SHARED_SOCKET = new UdpSocket(Protocol.UDP_PORT);

  /** What alerts call the camera. */
  private final String label;

  private final UdpSocket socket;
  private final Inbox inbox;
  private final DoubleArraySubscriber measurements;
  private final DoubleArraySubscriber statuses;
  private final DoubleArrayPublisher robotPose;
  private final Alert disconnected;
  private final Alert wrongVersion;

  private double lastHeard = Double.NEGATIVE_INFINITY;
  private int version = Protocol.VERSION;
  private LodestoneStatus status;

  /**
   * Starts listening to a camera.
   *
   * @param name the camera's name, as in its settings
   */
  public LodestoneCamera(String name) {
    this(name, NetworkTableInstance.getDefault(), SHARED_SOCKET);
  }

  /** For tests. */
  LodestoneCamera(String name, NetworkTableInstance nt, UdpSocket socket) {
    this.socket = socket;
    inbox = new Inbox(name);
    measurements = subscribe(nt, Protocol.topic(name, "measurement"));
    statuses = subscribe(nt, Protocol.topic(name, "status"));
    robotPose =
        nt.getDoubleArrayTopic(Protocol.topic(name, "robotPose")).publish(PubSubOption.SEND_ALL);
    label = "Lodestone camera \"" + name + "\"";
    disconnected = new Alert(label + " is disconnected", Alert.Level.MEDIUM);
    wrongVersion = new Alert(label + " has the wrong protocol version", Alert.Level.HIGH);
    synchronized (socket) {
      socket.add(name, inbox);
    }
  }

  private static DoubleArraySubscriber subscribe(NetworkTableInstance nt, String topic) {
    return nt.getDoubleArrayTopic(topic).subscribe(new double[0], EVERY_VALUE);
  }

  /**
   * The newest measurement you haven't been given yet, if there is one. Older ones are skipped,
   * which loses very little: pictures a few milliseconds apart are mostly wrong in the same way.
   *
   * @return the measurement, or empty if nothing new has arrived in the last 0.1 s
   */
  public Optional<LodestoneMeasurement> getLatest() {
    synchronized (socket) {
      double now = poll();
      return Optional.ofNullable(inbox.takeNewest(now));
    }
  }

  /**
   * Every measurement you haven't been given yet, oldest first, for logging or your own filter. Use
   * this or {@link #getLatest}, not both: each measurement is only given out once.
   *
   * @return the measurements of the last 0.1 s; often empty
   */
  public List<LodestoneMeasurement> getAllUnread() {
    synchronized (socket) {
      double now = poll();
      List<LodestoneMeasurement> all = new ArrayList<>();
      for (var m = inbox.takeOldest(now); m != null; m = inbox.takeOldest(now)) {
        all.add(m);
      }
      return all;
    }
  }

  /**
   * Whether the camera is running, reachable, and works with this version of the library. It may
   * still not see any tags.
   *
   * @return true if it was heard from in the last 0.5 s
   */
  public boolean isConnected() {
    synchronized (socket) {
      double now = poll();
      return isHeard(now) && version == Protocol.VERSION;
    }
  }

  /**
   * What the camera is doing, its frame rate and its temperature.
   *
   * @return the latest status, or empty if the camera isn't connected
   */
  public Optional<LodestoneStatus> getStatus() {
    synchronized (socket) {
      return isConnected() ? Optional.ofNullable(status) : Optional.empty();
    }
  }

  /**
   * Tells the camera where the robot is now, which helps it find tags again after losing them all.
   * Optional; call it every loop.
   *
   * <p><b>Only call this once the pose is really known</b>, for example after a camera has seen a
   * tag. A pose estimator that hasn't been corrected yet says the robot is at its starting value,
   * and the camera would look for tags in the wrong place.
   *
   * @param pose the pose estimator's current pose
   */
  public void sendRobotPose(Pose2d pose) {
    double timeUs = Timer.getMonotonicTimestamp() * 1e6;
    robotPose.set(
        new double[] {
          Protocol.VERSION, timeUs, pose.getX(), pose.getY(), pose.getRotation().getRadians()
        });
  }

  /** Stops listening. Robot code doesn't need this; unit tests do. */
  @Override
  public void close() {
    synchronized (socket) {
      socket.remove(inbox);
    }
    measurements.close();
    statuses.close();
    robotPose.close();
    disconnected.close();
    wrongVersion.close();
  }

  /** Takes in everything that has arrived, and returns the time in seconds. */
  private double poll() {
    double now = Timer.getMonotonicTimestamp();
    socket.poll(now);
    for (var message : measurements.readQueue()) {
      hear(message.timestamp, message.value);
      inbox.offer(message.value, now);
    }
    for (var message : statuses.readQueue()) {
      hear(message.timestamp, message.value);
      LodestoneStatus newStatus = Protocol.status(message.value);
      if (newStatus != null) {
        status = newStatus;
      }
    }
    disconnected.set(!isHeard(now));
    wrongVersion.set(isHeard(now) && version != Protocol.VERSION);
    return now;
  }

  /** Notes when a message came, and its version. */
  private void hear(long timeNs, double[] values) {
    if (values.length == 0) {
      return;
    }
    lastHeard = Math.max(lastHeard, timeNs / 1e9);
    int newVersion = (int) values[0];
    if (newVersion != version) {
      version = newVersion;
      wrongVersion.setText(
          "%s uses protocol version %d, but this robot code needs %d. Update %s."
              .formatted(
                  label,
                  version,
                  Protocol.VERSION,
                  version < Protocol.VERSION ? "Lodestone on the camera" : "LodestoneLib"));
    }
  }

  private boolean isHeard(double now) {
    return now - lastHeard < DISCONNECTED_AFTER;
  }
}
