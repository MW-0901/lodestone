package lodestone.lib;

import static lodestone.lib.Messages.measurement;
import static lodestone.lib.Messages.packet;
import static org.junit.jupiter.api.Assertions.assertArrayEquals;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.io.IOException;
import java.net.DatagramSocket;
import java.nio.file.Path;
import java.util.Arrays;
import java.util.List;
import java.util.function.BooleanSupplier;
import lodestone.lib.LodestoneStatus.State;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;
import org.wpilib.hardware.hal.HAL;
import org.wpilib.math.geometry.Pose2d;
import org.wpilib.math.geometry.Rotation2d;
import org.wpilib.math.geometry.Rotation3d;
import org.wpilib.math.geometry.Transform3d;
import org.wpilib.networktables.DoubleArrayPublisher;
import org.wpilib.networktables.NetworkTableInstance;
import org.wpilib.networktables.PubSubOption;
import org.wpilib.simulation.AlertSim;
import org.wpilib.system.Timer;

/** A robot and a camera, talking over real NetworkTables and UDP on this computer. */
class LodestoneCameraTest {
  @TempDir Path folder;

  private NetworkTableInstance robot;
  private NetworkTableInstance pi;
  private DoubleArrayPublisher measurements;
  private DoubleArrayPublisher statuses;
  private int udpPort;
  private UdpSocket socket;
  private LodestoneCamera camera;

  @BeforeEach
  void connect() throws IOException {
    assertTrue(HAL.initialize());
    udpPort = Messages.freePort();
    int ntPort = Messages.freePort();
    robot = NetworkTableInstance.create();
    robot.startServer(folder.resolve("nt.json").toString(), "127.0.0.1", "", ntPort);
    pi = NetworkTableInstance.create();
    pi.setServer("127.0.0.1", ntPort);
    pi.startClient("lodestone-front");
    measurements = publish("measurement");
    statuses = publish("status");
    socket = new UdpSocket(udpPort);
    camera = new LodestoneCamera("front", robot, socket);
    await(() -> pi.isConnected() && pi.getServerTimeOffset().isPresent());
    // Until the robot's subscriptions reach the camera's side, only the last of several values is
    // sent. Tests also flush as Lodestone does, or values wait up to 0.1 s and are too old.
    Timer.delay(0.2);
  }

  @AfterEach
  void disconnect() {
    camera.close();
    pi.close();
    robot.close();
    assertFalse(socket.isOpen());
    assertEquals(0, AlertSim.getCount());
  }

  @Test
  void readsNetworkTables() {
    double capture = Timer.getMonotonicTimestamp();
    measurements.set(measurement(0, capture, 1.5));
    pi.flush();
    LodestoneMeasurement m = awaitMeasurement();
    assertEquals(1.5, m.pose().getX());
    assertEquals(capture, m.timestamp(), 1e-6);
    assertTrue(camera.getLatest().isEmpty());
  }

  @Test
  void readsUdpAndSkipsTheCopy() throws IOException {
    double capture = Timer.getMonotonicTimestamp();
    double[] first = measurement(0, capture, 1);
    Messages.send(udpPort, packet("front", first));
    assertEquals(1, camera.getLatest().orElseThrow().pose().getX());

    // The copy of the first is skipped; the second only comes over NetworkTables.
    measurements.set(first);
    measurements.set(measurement(1, capture + 0.001, 2));
    pi.flush();
    assertEquals(2, awaitMeasurement().pose().getX());
    assertTrue(camera.getAllUnread().isEmpty());
  }

  @Test
  void carriesOnWithoutUdp() throws IOException {
    try (DatagramSocket other = new DatagramSocket()) {
      UdpSocket blocked = new UdpSocket(other.getLocalPort());
      try (LodestoneCamera second = new LodestoneCamera("front", robot, blocked)) {
        assertFalse(blocked.isOpen());
        measurements.set(measurement(0, Timer.getMonotonicTimestamp(), 1));
        pi.flush();
        await(() -> second.getLatest().isPresent());
      }
    }
  }

  @Test
  void givesOutAllInOrder() {
    double capture = Timer.getMonotonicTimestamp();
    for (int i = 0; i < 5; i++) {
      measurements.set(measurement(i, capture + i * 0.0001, i));
    }
    pi.flush();
    var all = new java.util.ArrayList<LodestoneMeasurement>();
    await(
        () -> {
          all.addAll(camera.getAllUnread());
          return all.size() == 5;
        });
    assertEquals(List.of(0.0, 1.0, 2.0, 3.0, 4.0), all.stream().map(m -> m.pose().getX()).toList());
  }

  @Test
  void noticesConnectingAndDisconnecting() {
    assertFalse(camera.isConnected());
    assertTrue(camera.getStatus().isEmpty());
    assertAlert("Lodestone camera \"front\" is disconnected");

    statuses.set(new double[] {2, 1, 354, 120, 61.5});
    pi.flush();
    await(camera::isConnected);
    assertEquals(new LodestoneStatus(State.TRACKING, 354, 61.5), camera.getStatus().orElseThrow());
    assertEquals(0, AlertSim.getActive().length);

    await(() -> !camera.isConnected()); // no more statuses
    assertTrue(camera.getStatus().isEmpty());
    assertAlert("Lodestone camera \"front\" is disconnected");
  }

  @Test
  void refusesOtherVersions() {
    double[] versionOne = measurement(0, Timer.getMonotonicTimestamp(), 1);
    versionOne[0] = 1;
    measurements.set(versionOne);
    statuses.set(new double[] {1, 1, 354, 120, 61.5});
    pi.flush();
    String start = "Lodestone camera \"front\" uses protocol version ";
    awaitAlert(start + "1, but this robot code needs 2. Update Lodestone on the camera.");
    assertFalse(camera.isConnected());
    assertTrue(camera.getStatus().isEmpty());
    assertTrue(camera.getAllUnread().isEmpty());

    statuses.set(new double[] {3, 1, 354, 120, 61.5});
    pi.flush();
    awaitAlert(start + "3, but this robot code needs 2. Update LodestoneLib.");

    statuses.set(new double[] {2, 1, 354, 120, 61.5});
    pi.flush();
    await(camera::isConnected);
    assertEquals(0, AlertSim.getActive().length);
  }

  @Test
  void sendsTheRobotPose() {
    var received =
        pi.getDoubleArrayTopic("/lodestone/front/robotPose")
            .subscribe(new double[0], PubSubOption.SEND_ALL);
    camera.sendRobotPose(new Pose2d(1, -2, Rotation2d.fromRadians(0.5)));
    await(() -> received.get().length > 0);
    double[] values = received.get();
    assertEquals(Timer.getMonotonicTimestamp(), values[1] / 1e6, 1);
    values[1] = 0;
    assertArrayEquals(new double[] {2, 0, 1, -2, 0.5}, values, 1e-12);
  }

  @Test
  void readsTheSimulatedCamera() {
    // 2 m in front of tag 1, facing it
    Pose2d truth = new Pose2d(-1.607, -3.39, Rotation2d.PI);
    Transform3d mount = new Transform3d(0, 0, 0.5, new Rotation3d());
    try (LodestoneCamera real = new LodestoneCamera("sim");
        LodestoneCameraSim sim = new LodestoneCameraSim("sim", mount)) {
      sim.update(truth);
      LodestoneMeasurement m = real.getLatest().orElseThrow();
      assertEquals(0, m.pose().getTranslation().getDistance(truth.getTranslation()), 0.3);
      assertTrue(sim.getVisibleTags().contains(1));
      assertEquals(sim.getVisibleTags().size(), m.tagCount());
      assertEquals(0, m.pose().getRotation().minus(truth.getRotation()).getRadians(), 0.15);
      assertEquals(Timer.getMonotonicTimestamp(), m.timestamp(), 0.05);
      assertEquals(State.TRACKING, real.getStatus().orElseThrow().state());

      sim.setBlocked(true);
      Timer.delay(0.11);
      sim.update(truth);
      assertTrue(real.getLatest().isEmpty());
      assertEquals(State.SWEEP, real.getStatus().orElseThrow().state());

      // Turned away from every tag, against the wall
      sim.setBlocked(false);
      sim.update(new Pose2d(0, 3.5, Rotation2d.CCW_90DEG));
      assertTrue(real.getLatest().isEmpty());
      assertEquals(List.of(), sim.getVisibleTags());
    }
  }

  private DoubleArrayPublisher publish(String topic) {
    return pi.getDoubleArrayTopic("/lodestone/front/" + topic)
        .publish(PubSubOption.SEND_ALL, PubSubOption.KEEP_DUPLICATES);
  }

  private LodestoneMeasurement awaitMeasurement() {
    LodestoneMeasurement[] found = new LodestoneMeasurement[1];
    await(
        () -> {
          found[0] = camera.getLatest().orElse(null);
          return found[0] != null;
        });
    return found[0];
  }

  private void awaitAlert(String text) {
    await(
        () -> {
          camera.isConnected();
          return activeAlerts().equals(List.of(text));
        });
  }

  private static void assertAlert(String text) {
    assertEquals(List.of(text), activeAlerts());
  }

  private static List<String> activeAlerts() {
    return Arrays.stream(AlertSim.getActive()).map(alert -> alert.text).toList();
  }

  private static void await(BooleanSupplier condition) {
    double end = Timer.getMonotonicTimestamp() + 5;
    while (!condition.getAsBoolean()) {
      assertTrue(Timer.getMonotonicTimestamp() < end, "nothing happened in 5 s");
      Timer.delay(0.001);
    }
  }
}
