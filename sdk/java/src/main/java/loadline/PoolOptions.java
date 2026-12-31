package loadline;

/**
 * What a pool tells the agent about itself. Everything is optional.
 *
 * <pre>{@code
 * loadline.pool("emails", new PoolOptions().profile(Profile.THROUGHPUT).priority(Priority.LOW));
 * }</pre>
 */
public final class PoolOptions {
  Profile profile;
  Priority priority;
  Integer max;
  Integer min;

  /** How strict to be about latency in this pool. Default: the agent's profile. */
  public PoolOptions profile(Profile profile) {
    this.profile = profile;
    return this;
  }

  /** Which pools back off first when the node is under pressure. Default {@link Priority#NORMAL}. */
  public PoolOptions priority(Priority priority) {
    this.priority = priority;
    return this;
  }

  /** Never allow more concurrent work than this in the pool, across processes. */
  public PoolOptions max(int max) {
    this.max = max;
    return this;
  }

  /** Never limit the pool below this. */
  public PoolOptions min(int min) {
    this.min = min;
    return this;
  }
}
