package loadline;

/**
 * Thrown when work is turned away because its pool is at its limit.
 *
 * <p>It carries no stack trace: turning work away has to stay cheap exactly
 * when there is too much of it.
 */
public final class OverloadedException extends RuntimeException {
  private static final long serialVersionUID = 1L;

  /** Why the work was turned away. */
  public enum Reason {
    /** There was no free slot and no room to wait for one. */
    FULL,
    /** It waited as long as it was allowed to. */
    TIMEOUT
  }

  private final String pool;
  private final Reason reason;

  OverloadedException(String pool, Reason reason) {
    super(
        "loadline: pool \"" + pool + "\" is at its limit (" + reason.name().toLowerCase(java.util.Locale.ROOT) + ")",
        null,
        false,
        false);
    this.pool = pool;
    this.reason = reason;
  }

  /** The name of the pool that was full. */
  public String pool() {
    return pool;
  }

  public Reason reason() {
    return reason;
  }
}
