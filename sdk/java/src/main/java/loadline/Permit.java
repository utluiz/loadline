package loadline;

import java.util.concurrent.atomic.AtomicBoolean;

/**
 * A slot in a {@link Pool}, held until it is closed.
 *
 * <pre>{@code
 * try (Permit permit = pool.acquire()) {
 *   render(image);
 * }
 * }</pre>
 */
public final class Permit implements AutoCloseable {
  private final Pool pool;
  private final long start;
  private final AtomicBoolean released = new AtomicBoolean();

  Permit(Pool pool, long start) {
    this.pool = pool;
    this.start = start;
  }

  /** Gives the slot back and counts the work as done. Closing twice does nothing. */
  @Override
  public void close() {
    release(true);
  }

  /**
   * Gives the slot back. Pass {@code false} to leave the duration out of the
   * latency statistics, for work that was abandoned and says nothing about
   * how long the real thing takes.
   */
  public void release(boolean record) {
    if (released.compareAndSet(false, true)) pool.leave(start, record);
  }
}
