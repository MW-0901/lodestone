package lodestone.lib;

import static lodestone.lib.Messages.measurement;
import static lodestone.lib.Messages.packet;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.io.IOException;
import java.net.DatagramSocket;
import java.util.Arrays;
import org.junit.jupiter.api.Test;

class UdpSocketTest {
  @Test
  void sortsPacketsByCamera() throws IOException {
    int port = Messages.freePort();
    UdpSocket socket = new UdpSocket(port);
    Inbox front = new Inbox("front");
    Inbox back = new Inbox("back");
    socket.add("front", front);
    socket.add("back", back);

    Messages.send(port, packet("front", measurement(0, 10.020, 1)));
    // Captured earlier and arriving later, but from another camera
    Messages.send(port, packet("back", measurement(0, 10.000, 2)));
    Messages.send(port, packet("other", measurement(0, 10.021, 3)));
    Messages.send(port, "hello".getBytes());
    byte[] whole = packet("front", measurement(1, 10.022, 4));
    Messages.send(port, Arrays.copyOf(whole, whole.length - 8));
    Messages.send(port, new byte[1400]);
    Messages.send(port, packet("back", measurement(1, 10.003, 5)));

    socket.poll(10.03); // sending over loopback is done when send returns
    assertEquals(1, front.takeOldest(10.03).pose().getX());
    assertNull(front.takeOldest(10.03));
    assertEquals(2, back.takeOldest(10.03).pose().getX());
    assertEquals(5, back.takeOldest(10.03).pose().getX());
    assertNull(back.takeOldest(10.03));

    // One camera less, then none
    socket.remove(front);
    assertTrue(socket.isOpen());
    socket.remove(back);
    assertFalse(socket.isOpen());
    new DatagramSocket(port).close(); // the port is free again
  }

  @Test
  void carriesOnWithoutThePort() throws IOException {
    try (DatagramSocket other = new DatagramSocket()) {
      UdpSocket socket = new UdpSocket(other.getLocalPort());
      Inbox inbox = new Inbox("front");
      socket.add("front", inbox);
      assertFalse(socket.isOpen());
      socket.poll(10);
      assertNull(inbox.takeNewest(10));
      socket.remove(inbox);
    }
  }
}
