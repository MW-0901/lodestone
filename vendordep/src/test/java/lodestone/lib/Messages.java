package lodestone.lib;

import java.io.IOException;
import java.net.DatagramPacket;
import java.net.DatagramSocket;
import java.net.InetAddress;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.charset.StandardCharsets;

/** What a camera sends, built from docs/protocol.md without using the library. */
final class Messages {
  private Messages() {}

  /** A measurement whose x tells it apart from others. */
  static double[] measurement(double seq, double captureSeconds, double x) {
    return new double[] {2, seq, captureSeconds * 1e6, x, -2, 0.5, 0.01, 0.02, 0.005, 3, 1};
  }

  static byte[] packet(String camera, double[] values) {
    byte[] name = camera.getBytes(StandardCharsets.US_ASCII);
    ByteBuffer packet =
        ByteBuffer.allocate(6 + name.length + 8 * values.length).order(ByteOrder.LITTLE_ENDIAN);
    packet.put(new byte[] {'L', 'D', 'S', 'T', (byte) values[0], (byte) name.length}).put(name);
    for (double value : values) {
      packet.putDouble(value);
    }
    return packet.array();
  }

  static void send(int port, byte[] packet) throws IOException {
    try (DatagramSocket sender = new DatagramSocket()) {
      sender.send(
          new DatagramPacket(packet, packet.length, InetAddress.getLoopbackAddress(), port));
    }
  }

  /** A UDP port that nothing uses. */
  static int freePort() throws IOException {
    try (DatagramSocket socket = new DatagramSocket()) {
      return socket.getLocalPort();
    }
  }
}
