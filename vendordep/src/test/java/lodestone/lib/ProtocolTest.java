package lodestone.lib;

import static org.junit.jupiter.api.Assertions.assertArrayEquals;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;
import java.util.Arrays;
import java.util.HexFormat;
import lodestone.lib.LodestoneStatus.State;
import org.junit.jupiter.api.Test;

class ProtocolTest {
  /** The bytes that Lodestone's own tests expect from its sender (crates/nt/src/wire.rs). */
  private static final byte[] FROM_LODESTONE =
      HexFormat.of()
          .parseHex(
              "4c445354020763616d2d6f6e6500000000000000400000000000001c4000000056346f9d41000000"
                  + "000000f43f00000000000004c09a9999999999b93f7b14ae47e17a843f7b14ae47e17a943fb81e85"
                  + "eb51b89e3f0000000000000040000000000000f03f");

  @Test
  void readsLodestonesPacket() {
    ByteBuffer packet = ByteBuffer.wrap(FROM_LODESTONE);
    assertTrue(Protocol.isPacket(packet));
    assertTrue(Protocol.isFrom(packet, ascii("cam-one")));
    double[] values = new double[Protocol.MEASUREMENT_LENGTH];
    Protocol.readPacket(packet, values);
    assertArrayEquals(
        new double[] {2, 7, 123456789.5, 1.25, -2.5, 0.1, 0.01, 0.02, 0.03, 2, 1}, values);
  }

  @Test
  void tellsNamesApart() {
    ByteBuffer packet = ByteBuffer.wrap(FROM_LODESTONE);
    for (String other : new String[] {"", "cam", "cam-two", "cam-one-b"}) {
      assertFalse(Protocol.isFrom(packet, ascii(other)), other);
    }
  }

  @Test
  void refusesPartialPackets() {
    for (int length = 0; length < FROM_LODESTONE.length; length++) {
      assertFalse(Protocol.isPacket(ByteBuffer.wrap(Arrays.copyOf(FROM_LODESTONE, length))));
    }
    byte[] longer = Arrays.copyOf(FROM_LODESTONE, FROM_LODESTONE.length + 1);
    assertFalse(Protocol.isPacket(ByteBuffer.wrap(longer)));
  }

  @Test
  void refusesOtherPackets() {
    // The magic, the version and the length of the name
    for (int i = 0; i < 6; i++) {
      byte[] changed = FROM_LODESTONE.clone();
      changed[i] ^= 1;
      assertFalse(Protocol.isPacket(ByteBuffer.wrap(changed)), "byte " + i);
    }
    byte[] longName = FROM_LODESTONE.clone();
    longName[5] = (byte) 255;
    assertFalse(Protocol.isPacket(ByteBuffer.wrap(longName)));
  }

  @Test
  void readsStatus() {
    assertEquals(
        new LodestoneStatus(State.TRACKING, 354, 61.5),
        Protocol.status(new double[] {2, 1, 354, 120, 61.5}));
    assertEquals(State.SWEEP, Protocol.status(new double[] {2, 4, 0, 0, 0}).state());
    assertEquals(State.UNKNOWN, Protocol.status(new double[] {2, 5, 0, 0, 0}).state());
    assertEquals(State.UNKNOWN, Protocol.status(new double[] {2, -1, 0, 0, 0}).state());
    assertNull(Protocol.status(new double[] {1, 1, 354, 120, 61.5}));
    assertNull(Protocol.status(new double[] {2, 1, 354}));
    assertNull(Protocol.status(new double[0]));
  }

  private static byte[] ascii(String text) {
    return text.getBytes(StandardCharsets.US_ASCII);
  }
}
