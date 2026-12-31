package loadline.internal;

import java.io.BufferedReader;
import java.lang.management.GarbageCollectorMXBean;
import java.lang.management.ManagementFactory;
import java.lang.management.MemoryPoolMXBean;
import java.lang.management.MemoryType;
import java.lang.management.MemoryUsage;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.LinkedHashMap;
import java.util.Map;

/**
 * What only the JVM can know about itself: how full its heap is once the
 * garbage is gone, how much of its time goes to collecting it, how many
 * threads it runs, and how much CPU and memory it uses.
 *
 * <p>A JVM can be in trouble long before the node's CPU or memory show it. A
 * heap that is still nearly full after a collection is one step from {@code
 * OutOfMemoryError}, and by then the process spends its time collecting, not
 * serving. Not part of the SDK's API.
 */
public final class RuntimeProbe {
  private static final Path STATUS = Path.of("/proc/self/status");

  private long last = System.nanoTime();
  private long gcMs = collectionMs();
  private long cpuNs = ProcessCpu.nanos();
  private boolean rss = Files.isReadable(STATUS);

  /**
   * Heap in use right after the last collection of each part of the heap,
   * in bytes, or -1 if this JVM does not say.
   *
   * <p>Heap in use rises until a collection and then drops, so a plain
   * reading is mostly garbage: a healthy JVM fills its young generation many
   * times a minute. What is left after a collection is what the process
   * really holds on to. Until a part of the heap has been collected for the
   * first time it counts as empty, so the reading errs on the low side while
   * the JVM is young; a JVM that is close to its limit collects all the time.
   */
  static long liveHeap() {
    long live = 0;
    boolean known = false;
    for (MemoryPoolMXBean pool : ManagementFactory.getMemoryPoolMXBeans()) {
      if (pool.getType() != MemoryType.HEAP) continue;
      MemoryUsage after = pool.getCollectionUsage();
      if (after == null) continue;
      known = true;
      live += Math.max(0, after.getUsed());
    }
    if (!known) return -1;
    // Whatever was live at the last collection, no more than is in use now is.
    long now = ManagementFactory.getMemoryMXBean().getHeapMemoryUsage().getUsed();
    return Math.min(live, now);
  }

  /** The size at which the JVM dies of {@code OutOfMemoryError: Java heap space}, or -1. */
  static long heapLimit() {
    long max = ManagementFactory.getMemoryMXBean().getHeapMemoryUsage().getMax();
    if (max <= 0) max = Runtime.getRuntime().maxMemory();
    return max <= 0 || max == Long.MAX_VALUE ? -1 : max;
  }

  /** Time spent in collections since the JVM started, ms. */
  static long collectionMs() {
    long total = 0;
    for (GarbageCollectorMXBean collector : ManagementFactory.getGarbageCollectorMXBeans()) {
      // The concurrent collectors (ZGC, Shenandoah) report their cycles and
      // their pauses separately. A cycle runs next to the application; only
      // the pauses are time the application did not get.
      if (collector.getName().endsWith("Cycles")) continue;
      total += Math.max(0, collector.getCollectionTime());
    }
    return total;
  }

  /** Resident memory in bytes where the operating system says (Linux), or -1. */
  private long resident() {
    if (!rss) return -1;
    try (BufferedReader reader = Files.newBufferedReader(STATUS, StandardCharsets.ISO_8859_1)) {
      String line;
      while ((line = reader.readLine()) != null) {
        if (!line.startsWith("VmRSS:")) continue;
        String digits = line.replaceAll("[^0-9]", "");
        return digits.isEmpty() ? -1 : Long.parseLong(digits) * 1024;
      }
    } catch (Exception unreadable) {
      rss = false;
    }
    return -1;
  }

  /** Readings since the previous call, in the shape of the report's `runtime` field. */
  public Map<String, Object> sample() {
    Map<String, Object> out = new LinkedHashMap<>();
    long now = System.nanoTime();
    double elapsedMs = Math.max(1, (now - last) / 1e6);
    last = now;

    try {
      long used = liveHeap();
      long limit = heapLimit();
      if (used >= 0 && limit > 0) {
        out.put("heap_used", used);
        out.put("heap_limit", limit);
      }
    } catch (RuntimeException ignored) {
      // No heap reading, then.
    }

    try {
      long total = collectionMs();
      out.put("gc", round(Math.min(1, Math.max(0, total - gcMs) / elapsedMs)));
      gcMs = total;
    } catch (RuntimeException ignored) {
      // No collection reading, then.
    }

    try {
      // Platform threads, daemons included. Virtual threads are not counted:
      // they are not what a process runs out of.
      out.put("threads", ManagementFactory.getThreadMXBean().getThreadCount());
    } catch (RuntimeException ignored) {
      // No thread reading, then.
    }

    // Cores in use by this process: lets the agent tell this service's share
    // of a busy machine from everybody else's.
    long cpu = ProcessCpu.nanos();
    if (cpu >= 0 && cpuNs >= 0) out.put("cpu", round(Math.max(0, cpu - cpuNs) / 1e6 / elapsedMs));
    cpuNs = cpu;

    long resident = resident();
    if (resident > 0) out.put("rss", resident);
    return out;
  }

  private static double round(double value) {
    return Math.round(value * 1000) / 1000.0;
  }

  /**
   * CPU time of the process. The reading is an extension of the JDK's
   * management interface that a trimmed-down runtime image may not have, so
   * it is looked up once and done without if it is missing.
   */
  private static final class ProcessCpu {
    private static final java.lang.management.OperatingSystemMXBean BEAN = find();

    private static java.lang.management.OperatingSystemMXBean find() {
      try {
        java.lang.management.OperatingSystemMXBean bean = ManagementFactory.getOperatingSystemMXBean();
        return bean instanceof com.sun.management.OperatingSystemMXBean ? bean : null;
      } catch (RuntimeException | LinkageError missing) {
        return null;
      }
    }

    static long nanos() {
      if (BEAN == null) return -1;
      try {
        return ((com.sun.management.OperatingSystemMXBean) BEAN).getProcessCpuTime();
      } catch (RuntimeException | LinkageError missing) {
        return -1;
      }
    }
  }
}
