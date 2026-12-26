package lodestone.lib;

import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.charset.StandardCharsets;
import lodestone.lib.LodestoneStatus.State;

/** The messages of docs/protocol.md. */
final class Protocol {
  /** The first value of every message. */
  static final int VERSION = 2;

  static final int UDP_PORT = 5809;

  // Places in a measurement. The standard deviations of y and theta follow STD_DEV_X.
  static final int CAPTURE_TIME_US = 2;
  static final int X = 3;
  static final int Y = 4;
  static final int THETA = 5;
  static final int STD_DEV_X = 6;
  static final int TAG_COUNT = 9;
  static final int MEASUREMENT_LENGTH = 11;

  private static final int STATUS_LENGTH = 5;
  private static final State[] STATES = State.values();
  private static final byte[] MAGIC = "LDST".getBytes(StandardCharsets.US_ASCII);
  private static final int UDP_HEADER = 6;

  private Protocol() {}

  static String topic(String camera, String name) {
    return "/lodestone/" + camera + "/" + name;
  }

  /** Whether these values are a measurement this library can use. */
  static boolean isMeasurement(double[] values) {
    if (values.length < MEASUREMENT_LENGTH || values[0] != VERSION) {
      return false;
    }
    for (int i = CAPTURE_TIME_US; i <= TAG_COUNT; i++) {
      if (!Double.isFinite(values[i])) {
        return false;
      }
    }
    return values[STD_DEV_X] > 0 && values[STD_DEV_X + 1] > 0 && values[STD_DEV_X + 2] > 0;
  }

  /** The status in these values, or null if it isn't one this library can use. */
  static LodestoneStatus status(double[] values) {
    if (values.length < STATUS_LENGTH || values[0] != VERSION) {
      return null;
    }
    int state = (int) values[1];
    boolean known = state >= 0 && state < State.UNKNOWN.ordinal();
    return new LodestoneStatus(known ? STATES[state] : State.UNKNOWN, values[2], values[4]);
  }

  /** Whether this is a whole UDP packet of the right version. */
  static boolean isPacket(ByteBuffer packet) {
    if (packet.limit() < UDP_HEADER || packet.get(4) != VERSION) {
      return false;
    }
    for (int i = 0; i < MAGIC.length; i++) {
      if (packet.get(i) != MAGIC[i]) {
        return false;
      }
    }
    return packet.limit() == UDP_HEADER + nameLength(packet) + MEASUREMENT_LENGTH * Double.BYTES;
  }

  /** Whether a UDP packet is from the camera with this name. */
  static boolean isFrom(ByteBuffer packet, byte[] name) {
    if (nameLength(packet) != name.length) {
      return false;
    }
    for (int i = 0; i < name.length; i++) {
      if (packet.get(UDP_HEADER + i) != name[i]) {
        return false;
      }
    }
    return true;
  }

  /** Copies the measurement out of a UDP packet. */
  static void readPacket(ByteBuffer packet, double[] values) {
    packet.order(ByteOrder.LITTLE_ENDIAN);
    int start = UDP_HEADER + nameLength(packet);
    for (int i = 0; i < MEASUREMENT_LENGTH; i++) {
      values[i] = packet.getDouble(start + i * Double.BYTES);
    }
  }

  private static int nameLength(ByteBuffer packet) {
    return Byte.toUnsignedInt(packet.get(5));
  }
}
