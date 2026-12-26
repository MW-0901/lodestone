package lodestone.lib;

import static lodestone.lib.Messages.measurement;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertNull;

import org.junit.jupiter.api.Test;
import org.wpilib.math.linalg.VecBuilder;

class InboxTest {
  private final Inbox inbox = new Inbox("front");

  @Test
  void passesOnEverything() {
    inbox.offer(measurement(0, 10, 1.5), 10.003);
    LodestoneMeasurement m = inbox.takeNewest(10.003);
    assertEquals("front", m.camera());
    assertEquals(1.5, m.pose().getX());
    assertEquals(-2, m.pose().getY());
    assertEquals(0.5, m.pose().getRotation().getRadians(), 1e-12);
    assertEquals(10, m.timestamp());
    assertEquals(3, m.tagCount());
    assertEquals(VecBuilder.fill(0.01, 0.02, 0.005), m.frameStdDevs());
  }

  @Test
  void skipsTheSecondCopy() {
    inbox.offer(measurement(0, 10, 1), 10);
    inbox.offer(measurement(0, 10, 1), 10);
    assertNotNull(inbox.takeOldest(10));
    assertNull(inbox.takeOldest(10));
    // also after the first was given out
    inbox.offer(measurement(0, 10, 1), 10.005);
    assertNull(inbox.takeNewest(10.005));
  }

  @Test
  void skipsLateOnes() {
    inbox.offer(measurement(1, 10.003, 1), 10.01);
    inbox.offer(measurement(0, 10.000, 0), 10.01);
    inbox.offer(measurement(2, 10.006, 2), 10.01);
    assertEquals(1, inbox.takeOldest(10.01).pose().getX());
    assertEquals(2, inbox.takeOldest(10.01).pose().getX());
    assertNull(inbox.takeOldest(10.01));
  }

  @Test
  void takesTheNewestAndForgetsTheRest() {
    for (int i = 0; i < 5; i++) {
      inbox.offer(measurement(i, 10 + i * 0.003, i), 10.02);
    }
    assertEquals(4, inbox.takeNewest(10.02).pose().getX());
    assertNull(inbox.takeNewest(10.02));
  }

  @Test
  void carriesOnWhenTheCameraRestarts() {
    inbox.offer(measurement(5000, 10, 1), 10);
    assertNotNull(inbox.takeNewest(10));
    inbox.offer(measurement(0, 14, 2), 14);
    assertEquals(2, inbox.takeNewest(14).pose().getX());
  }

  @Test
  void skipsWrongTimes() {
    // Far in the future, which must not block the next one
    inbox.offer(measurement(0, 99, 1), 10);
    inbox.offer(measurement(1, 10.001, 2), 10);
    assertEquals(2, inbox.takeNewest(10).pose().getX());
    // Too old by the time the robot code asks
    inbox.offer(measurement(2, 10.01, 3), 10.01);
    assertNull(inbox.takeNewest(10.2));
    inbox.offer(measurement(3, 10.3, 4), 10.3);
    inbox.offer(measurement(4, 10.39, 5), 10.39);
    assertEquals(5, inbox.takeOldest(10.45).pose().getX());
  }

  @Test
  void skipsWrongValues() {
    double[] versionOne = measurement(0, 10, 1);
    versionOne[0] = 1;
    inbox.offer(versionOne, 10);
    inbox.offer(new double[] {2, 0, 10e6, 1}, 10);
    inbox.offer(new double[0], 10);
    for (int i = 2; i < 10; i++) {
      double[] broken = measurement(0, 10, 1);
      broken[i] = Double.NaN;
      inbox.offer(broken, 10);
    }
    double[] noStdDev = measurement(0, 10, 1);
    noStdDev[6] = 0;
    inbox.offer(noStdDev, 10);
    assertNull(inbox.takeNewest(10));
  }

  @Test
  void keepsOnlySoManyUnread() {
    for (int i = 0; i < 1000; i++) {
      inbox.offer(measurement(i, 10 + i * 1e-5, i), 10.02);
    }
    int given = 0;
    double last = 0;
    for (var m = inbox.takeOldest(10.02); m != null; m = inbox.takeOldest(10.02)) {
      given++;
      last = m.pose().getX();
    }
    assertEquals(64, given);
    assertEquals(999, last);
  }

  @Test
  void raisesStdDevsWithTheRate() {
    double root = Math.sqrt(2 * StdDevs.CORRELATION);
    // The first counts as if it came after the longest gap. x and y both get the larger one.
    assertStdDevs(10, 0.02 * root / 0.02, 0.005 * root / 0.02);
    assertStdDevs(10.005, 0.02 * root / 0.005, 0.005 * root / 0.005);
    assertStdDevs(10.015, 0.02 * root / 0.01, 0.005 * root / 0.01);
    assertStdDevs(12, 0.02 * root / 0.02, 0.005 * root / 0.02);
  }

  private void assertStdDevs(double time, double xy, double theta) {
    inbox.offer(measurement(0, time, 0), time);
    var stdDevs = inbox.takeNewest(time).stdDevs();
    assertEquals(xy, stdDevs.get(0, 0), 1e-9 * xy + 1e-9);
    assertEquals(xy, stdDevs.get(1, 0), 1e-9 * xy + 1e-9);
    assertEquals(theta, stdDevs.get(2, 0), 1e-9 * theta + 1e-9);
  }
}
