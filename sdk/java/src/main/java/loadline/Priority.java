package loadline;

/**
 * How a unit of work ranks against the rest of its pool, and how a pool
 * ranks against the other pools of the node.
 *
 * <p>Within a pool, {@link #CRITICAL} work (health checks) may exceed the
 * limit by a tenth and {@link #LOW} work is admitted only up to four fifths
 * of it. Between pools, low-priority pools back off first under resource
 * pressure.
 */
public enum Priority {
  CRITICAL,
  NORMAL,
  LOW;

  /** The name used on the wire: {@code critical}, {@code normal} or {@code low}. */
  public String wire() {
    return name().toLowerCase(java.util.Locale.ROOT);
  }

  /** In-flight count below which work of this priority is admitted. Mirrors the agent. */
  int ceiling(int limit) {
    switch (this) {
      case CRITICAL:
        return limit + Math.max(1, limit / 10);
      case LOW:
        return Math.max(1, (int) ((limit * 8L) / 10));
      default:
        return limit;
    }
  }
}
