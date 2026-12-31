package loadline;

import java.io.IOException;
import java.net.StandardProtocolFamily;
import java.net.UnixDomainSocketAddress;
import java.nio.ByteBuffer;
import java.nio.channels.ServerSocketChannel;
import java.nio.channels.SocketChannel;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.CopyOnWriteArrayList;
import loadline.internal.Json;

/** Stands in for the agent: records what the SDK sends, sends what the test says. */
final class FakeAgent implements AutoCloseable {
  final Path dir;
  final Path socket;
  final List<Map<String, Object>> received = new CopyOnWriteArrayList<>();
  private final Set<SocketChannel> connections = ConcurrentHashMap.newKeySet();
  private final String greeting;
  private volatile ServerSocketChannel server;

  /** An agent that says nothing when a client connects. */
  FakeAgent() throws IOException {
    this(null);
  }

  /** An agent that greets each client with {@code welcome}, a JSON object, or with nothing if {@code null}. */
  FakeAgent(String welcome) throws IOException {
    this.dir = Files.createTempDirectory("ll-");
    this.socket = dir.resolve("agent.sock");
    this.greeting = welcome;
  }

  static String welcome(String... proxied) {
    Map<String, Object> message = new LinkedHashMap<>();
    message.put("t", "welcome");
    message.put("v", 1);
    message.put("report_ms", 20);
    message.put("proxied", List.of(proxied));
    message.put("observe_only", false);
    message.put("profile", "latency");
    return Json.write(message);
  }

  FakeAgent listen() throws IOException {
    Files.deleteIfExists(socket);
    ServerSocketChannel listening = ServerSocketChannel.open(StandardProtocolFamily.UNIX);
    listening.bind(UnixDomainSocketAddress.of(socket));
    server = listening;
    Thread accepting = new Thread(() -> accept(listening), "fake-agent");
    accepting.setDaemon(true);
    accepting.start();
    return this;
  }

  private void accept(ServerSocketChannel listening) {
    try {
      for (;;) {
        SocketChannel connection = listening.accept();
        connections.add(connection);
        if (greeting != null) write(connection, greeting);
        Thread reading = new Thread(() -> read(connection), "fake-agent-connection");
        reading.setDaemon(true);
        reading.start();
      }
    } catch (IOException closed) {
      // The test closed the agent.
    }
  }

  private void read(SocketChannel connection) {
    ByteBuffer chunk = ByteBuffer.allocate(8192);
    StringBuilder pending = new StringBuilder();
    try {
      while (connection.read(chunk) >= 0) {
        chunk.flip();
        pending.append(StandardCharsets.UTF_8.decode(chunk));
        chunk.clear();
        int end;
        while ((end = pending.indexOf("\n")) >= 0) {
          Map<String, Object> message = Json.object(pending.substring(0, end));
          pending.delete(0, end + 1);
          if (message != null) received.add(message);
        }
      }
    } catch (IOException gone) {
      // The SDK went away, or the test closed the connection.
    } finally {
      connections.remove(connection);
    }
  }

  private static void write(SocketChannel connection, String line) {
    try {
      ByteBuffer bytes = ByteBuffer.wrap((line + "\n").getBytes(StandardCharsets.UTF_8));
      synchronized (connection) {
        while (bytes.hasRemaining()) connection.write(bytes);
      }
    } catch (IOException gone) {
      // The SDK went away.
    }
  }

  /** Sends a line as it is to every connected client. */
  void sendRaw(String line) {
    for (SocketChannel connection : connections) write(connection, line);
  }

  /** Sends {@code {"t":"limits","pools":{name:{"limit":limit}}}}; {@code null} is no limit. */
  void limit(String pool, Integer limit) {
    sendRaw("{\"t\":\"limits\",\"pools\":{\"" + pool + "\":{\"limit\":" + limit + "}}}");
  }

  List<Map<String, Object>> of(String type) {
    List<Map<String, Object>> matching = new ArrayList<>();
    for (Map<String, Object> message : received) if (type.equals(message.get("t"))) matching.add(message);
    return matching;
  }

  int connections() {
    return connections.size();
  }

  /** Stops listening and drops every client, as an agent that exits does. */
  void stop() {
    ServerSocketChannel listening = server;
    server = null;
    try {
      if (listening != null) listening.close();
    } catch (IOException ignored) {
      // Closed already.
    }
    for (SocketChannel connection : connections) {
      try {
        connection.close();
      } catch (IOException ignored) {
        // Closed already.
      }
    }
    connections.clear();
  }

  @Override
  public void close() throws IOException {
    stop();
    Files.deleteIfExists(socket);
    Files.deleteIfExists(dir);
  }
}
