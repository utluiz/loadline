package loadline.internal;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.lang.management.ManagementFactory;
import java.util.ArrayList;
import java.util.List;
import java.util.Map;
import org.junit.jupiter.api.Test;

class RuntimeProbeTest {
  private static final long MB = 1 << 20;

  /** Somewhere the optimiser cannot see into. */
  private static volatile Object sink;

  @Test
  void theHeapReadingFollowsWhatIsHeldNotTheGarbageInBetween() {
    System.gc();
    long before = RuntimeProbe.liveHeap();
    assertTrue(before > 0, "something survived the collection");

    // Garbage: a healthy JVM fills its young generation over and over. In
    // use climbs by hundreds of megabytes; what is held does not.
    for (int i = 0; i < 2000; i++) sink = new byte[256 * 1024];
    sink = null;
    long churned = RuntimeProbe.liveHeap();
    assertTrue(churned < before + 16 * MB, "garbage is not counted: " + before / MB + " MB before, " + churned / MB + " MB after");

    // Held: what is still there after a collection. In pieces small enough
    // that no collector gives each one regions of its own: G1 does that from
    // half a region up (as little as 512 KB), and then the whole regions are
    // in use, which for 1 MB pieces in 1 MB regions is twice what is held.
    List<byte[]> held = new ArrayList<>();
    for (int i = 0; i < 256; i++) held.add(new byte[256 * 1024]);
    System.gc();
    long with = RuntimeProbe.liveHeap();
    assertTrue(with >= before + 56 * MB, "64 MB held: " + before / MB + " MB before, " + with / MB + " MB with");
    assertTrue(with <= before + 96 * MB, "and not much more: " + with / MB + " MB");
    assertFalse(held.isEmpty());

    held.clear();
    System.gc();
    long after = RuntimeProbe.liveHeap();
    assertTrue(after < with - 48 * MB, "given back: " + with / MB + " MB with, " + after / MB + " MB after");
  }

  @Test
  void theLimitIsTheSizeTheHeapMayGrowTo() {
    long limit = RuntimeProbe.heapLimit();
    assertEquals(ManagementFactory.getMemoryMXBean().getHeapMemoryUsage().getMax(), limit);
    assertTrue(limit >= Runtime.getRuntime().totalMemory());
  }

  @Test
  void aSampleCarriesTheReadingsTheAgentKnowsAndTheThreadCount() throws Exception {
    RuntimeProbe probe = new RuntimeProbe();
    System.gc();
    long spin = System.nanoTime() + 100_000_000;
    while (System.nanoTime() < spin) sink = new byte[1024];
    Map<String, Object> sample = probe.sample();

    long used = (long) sample.get("heap_used");
    long limit = (long) sample.get("heap_limit");
    assertTrue(used > 0 && used < limit, used + " of " + limit);
    double gc = (double) sample.get("gc");
    assertTrue(gc > 0 && gc <= 1, "the collection just forced shows as time spent collecting: " + gc);
    assertEquals(ManagementFactory.getThreadMXBean().getThreadCount(), (int) sample.get("threads"), 2);
    double cpu = (double) sample.get("cpu");
    assertTrue(cpu > 0.3 && cpu < Runtime.getRuntime().availableProcessors() + 1, "one thread spinning is most of a core: " + cpu);
    boolean linux = System.getProperty("os.name").toLowerCase().contains("linux");
    assertEquals(linux, sample.containsKey("rss"), "resident memory is read where the system says");
    if (linux) assertTrue((long) sample.get("rss") > 8 * MB);
    // What a JVM does not have is left out, not made up.
    assertFalse(sample.containsKey("eld_p99_ms"));
    assertFalse(sample.containsKey("elu"));

    // Readings are per interval: with nothing collected since, the share is zero.
    Thread.sleep(20);
    assertEquals(0.0, (double) probe.sample().get("gc"));
  }
}
