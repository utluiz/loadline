package loadline;

import java.util.Locale;

/** How strict loadline is about latency: what it tolerates before it limits, and how long work may wait. */
public enum Profile {
  LATENCY,
  BALANCED,
  THROUGHPUT;

  /** The name used on the wire: {@code latency}, {@code balanced} or {@code throughput}. */
  public String wire() {
    return name().toLowerCase(Locale.ROOT);
  }

  /** The profile called {@code name}, or {@code null} if there is none. Never throws. */
  public static Profile parse(String name) {
    if (name == null) return null;
    switch (name.trim().toLowerCase(Locale.ROOT)) {
      case "latency":
        return LATENCY;
      case "balanced":
        return BALANCED;
      case "throughput":
        return THROUGHPUT;
      default:
        return null;
    }
  }
}
