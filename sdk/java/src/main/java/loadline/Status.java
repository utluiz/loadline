package loadline;

import java.util.List;
import java.util.OptionalInt;

/** The SDK's own view of where it stands, for health endpoints and tests. */
public final class Status {
  /** One pool as the SDK sees it. */
  public static final class PoolStatus {
    private final String name;
    private final OptionalInt limit;
    private final int inflight;
    private final int waiting;
    private final String enforcedBy;

    PoolStatus(Pool pool) {
      this.name = pool.name();
      this.limit = pool.limit();
      this.inflight = pool.inflight();
      this.waiting = pool.waiting();
      this.enforcedBy = pool.enforcedBy();
    }

    public String name() {
      return name;
    }

    /** Concurrent work allowed in this process. Empty while there is no limit. */
    public OptionalInt limit() {
      return limit;
    }

    public int inflight() {
      return inflight;
    }

    public int waiting() {
      return waiting;
    }

    /** {@code "sdk"} or {@code "proxy"}. */
    public String enforcedBy() {
      return enforcedBy;
    }

    @Override
    public String toString() {
      return name + "{limit=" + (limit.isPresent() ? String.valueOf(limit.getAsInt()) : "none") + ", inflight=" + inflight
          + ", waiting=" + waiting + ", enforcedBy=" + enforcedBy + "}";
    }
  }

  private final boolean connected;
  private final String socket;
  private final boolean observeOnly;
  private final List<PoolStatus> pools;

  Status(boolean connected, String socket, boolean observeOnly, List<PoolStatus> pools) {
    this.connected = connected;
    this.socket = socket;
    this.observeOnly = observeOnly;
    this.pools = List.copyOf(pools);
  }

  /** Whether the agent is reachable right now. */
  public boolean connected() {
    return connected;
  }

  /** The agent's socket, or {@code null} if there is no agent to talk to. */
  public String socket() {
    return socket;
  }

  /** Whether the agent only measures and limits nothing. */
  public boolean observeOnly() {
    return observeOnly;
  }

  public List<PoolStatus> pools() {
    return pools;
  }

  @Override
  public String toString() {
    return "Status{connected=" + connected + ", socket=" + socket + ", observeOnly=" + observeOnly + ", pools=" + pools + "}";
  }
}
