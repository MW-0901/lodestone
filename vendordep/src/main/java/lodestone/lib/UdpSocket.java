package lodestone.lib;

import java.io.IOException;
import java.net.InetSocketAddress;
import java.net.StandardProtocolFamily;
import java.nio.ByteBuffer;
import java.nio.channels.DatagramChannel;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;

/**
 * Receives the UDP copies of all cameras' measurements on one port, without waiting.
 *
 * <p>The copies only save time: NetworkTables brings the same measurements about 5 ms later. So
 * every failure here is silent, and leaves NetworkTables to do the work.
 */
final class UdpSocket {
  /** More than can pile up in the socket, so that reading it always ends. */
  private static final int MAX_PACKETS = 1000;

  private record Camera(byte[] name, Inbox inbox) {}

  private final int port;
  private final List<Camera> cameras = new ArrayList<>();
  private final ByteBuffer packet = ByteBuffer.allocateDirect(512);
  private final double[] values = new double[Protocol.MEASUREMENT_LENGTH];

  /** Null while there are no cameras, or if the port couldn't be opened. */
  private DatagramChannel channel;

  UdpSocket(int port) {
    this.port = port;
  }

  /** Starts sorting this camera's packets into its inbox. The first camera opens the port. */
  void add(String name, Inbox inbox) {
    if (cameras.isEmpty()) {
      open();
    }
    cameras.add(new Camera(name.getBytes(StandardCharsets.UTF_8), inbox));
  }

  /** The last camera closes the port. */
  void remove(Inbox inbox) {
    cameras.removeIf(camera -> camera.inbox == inbox);
    if (cameras.isEmpty()) {
      close();
    }
  }

  boolean isOpen() {
    return channel != null;
  }

  /** Reads everything that has arrived, for all cameras. */
  void poll(double now) {
    if (channel == null) {
      return;
    }
    try {
      for (int i = 0; i < MAX_PACKETS; i++) {
        packet.clear();
        if (channel.receive(packet) == null) {
          return;
        }
        packet.flip();
        if (Protocol.isPacket(packet)) {
          deliver(now);
        }
      }
    } catch (IOException e) {
      if (!channel.isOpen()) {
        channel = null;
      }
    }
  }

  private void deliver(double now) {
    Protocol.readPacket(packet, values);
    for (int i = 0; i < cameras.size(); i++) {
      if (Protocol.isFrom(packet, cameras.get(i).name)) {
        cameras.get(i).inbox.offer(values, now);
      }
    }
  }

  private void open() {
    try {
      channel = DatagramChannel.open(StandardProtocolFamily.INET);
      channel.configureBlocking(false);
      channel.bind(new InetSocketAddress(port));
    } catch (IOException e) {
      close(); // another program has the port
    }
  }

  private void close() {
    if (channel != null) {
      try {
        channel.close();
      } catch (IOException e) {
        // nothing left to do
      }
      channel = null;
    }
  }
}
