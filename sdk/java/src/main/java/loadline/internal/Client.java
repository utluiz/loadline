package loadline.internal;

import java.io.IOException;
import java.net.StandardProtocolFamily;
import java.net.UnixDomainSocketAddress;
import java.nio.ByteBuffer;
import java.nio.channels.SocketChannel;
import java.nio.charset.StandardCharsets;
import java.nio.file.Path;
import java.util.Map;

/**
 * The connection to the agent: newline-delimited JSON over a Unix socket.
 *
 * <p>Nothing here may take the service down or keep it alive: errors are
 * swallowed, the thread is a daemon, and the connection is retried for as
 * long as the process runs. Not part of the SDK's API.
 */
public final class Client {
  /** What the owner of the connection is told. All three are called on the connection's thread. */
  public interface Handlers {
    void connect();

    void disconnect();

    void message(Map<String, Object> message);
  }

  private static final long FIRST_RETRY_MS = 100;
  private static final long MAX_RETRY_MS = 5000;
  /** A line from the agent longer than this is not a message. */
  private static final int MAX_LINE = 1 << 20;

  private final Path path;
  private final Handlers handlers;
  private final Object writing = new Object();
  private volatile SocketChannel channel;
  private volatile boolean connected;
  private volatile boolean closed;
  private Thread thread;

  public Client(Path path, Handlers handlers) {
    this.path = path;
    this.handlers = handlers;
  }

  public boolean connected() {
    return connected;
  }

  /** Starts connecting, and reconnecting, in the background. */
  public synchronized void connect() {
    if (closed || thread != null) return;
    thread = new Thread(this::run, "loadline-agent");
    thread.setDaemon(true);
    thread.start();
  }

  private void run() {
    long retryMs = FIRST_RETRY_MS;
    while (!closed) {
      boolean was = false;
      try (SocketChannel socket = SocketChannel.open(StandardProtocolFamily.UNIX)) {
        socket.connect(UnixDomainSocketAddress.of(path));
        channel = socket;
        connected = true;
        was = true;
        retryMs = FIRST_RETRY_MS;
        if (closed) break;
        quietly(handlers::connect);
        read(socket);
      } catch (IOException | RuntimeException gone) {
        // No agent there, or it went away. Either way: try again later.
      } finally {
        connected = false;
        channel = null;
        if (was && !closed) quietly(handlers::disconnect);
      }
      if (closed) break;
      try {
        Thread.sleep(retryMs);
      } catch (InterruptedException e) {
        break;
      }
      retryMs = Math.min(retryMs * 2, MAX_RETRY_MS);
    }
  }

  private void read(SocketChannel socket) throws IOException {
    ByteBuffer chunk = ByteBuffer.allocate(8192);
    byte[] line = new byte[1024];
    int length = 0;
    boolean skipping = false;
    while (!closed) {
      chunk.clear();
      int count = socket.read(chunk);
      if (count < 0) return;
      chunk.flip();
      while (chunk.hasRemaining()) {
        byte b = chunk.get();
        if (b == '\n') {
          if (!skipping && length > 0) deliver(new String(line, 0, length, StandardCharsets.UTF_8));
          length = 0;
          skipping = false;
        } else if (!skipping) {
          if (length == MAX_LINE) {
            // Not a message. Drop it up to the end of its line.
            skipping = true;
            length = 0;
            line = new byte[1024];
            continue;
          }
          if (length == line.length) line = java.util.Arrays.copyOf(line, Math.min(MAX_LINE, line.length * 2));
          line[length++] = b;
        }
      }
    }
  }

  private void deliver(String line) {
    if (line.isBlank()) return;
    Map<String, Object> message = Json.object(line);
    if (message == null) return;
    quietly(() -> handlers.message(message));
  }

  /** A bug in a handler must not surface in the service, or end the connection. */
  private static void quietly(Runnable handler) {
    try {
      handler.run();
    } catch (RuntimeException | LinkageError ignored) {
      // Swallowed on purpose.
    }
  }

  /**
   * Sends one message. Returns whether it was handed to the socket.
   *
   * <p>Call it from a thread that may wait: an agent that has stopped reading
   * holds the caller until the connection goes. The SDK only sends from its
   * own reporting thread.
   */
  public boolean send(String message) {
    SocketChannel socket = channel;
    if (socket == null || !connected) return false;
    ByteBuffer bytes = ByteBuffer.wrap((message + "\n").getBytes(StandardCharsets.UTF_8));
    try {
      synchronized (writing) {
        while (bytes.hasRemaining()) socket.write(bytes);
      }
      return true;
    } catch (IOException | RuntimeException gone) {
      // The reading side notices too, and reconnects. Half a line may have
      // gone out, so the connection is of no more use.
      try {
        socket.close();
      } catch (IOException ignored) {
        // Already closed.
      }
      return false;
    }
  }

  /** Disconnects for good. */
  public synchronized void close() {
    closed = true;
    connected = false;
    SocketChannel socket = channel;
    channel = null;
    if (socket != null) {
      try {
        socket.close();
      } catch (IOException ignored) {
        // Already closed.
      }
    }
    if (thread != null) thread.interrupt();
  }
}
