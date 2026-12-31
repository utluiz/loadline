package loadline;

import java.util.concurrent.Callable;

/** Waiting for things that happen on other threads and in other processes. */
final class Await {
  private Await() {}

  /** Waits until {@code condition} gives something other than {@code null} or {@code false}, and returns it. */
  static <T> T until(Callable<T> condition, long ms, String what) throws Exception {
    long deadline = System.nanoTime() + ms * 1_000_000;
    Exception last = null;
    for (;;) {
      try {
        T value = condition.call();
        if (value != null && !Boolean.FALSE.equals(value)) return value;
        last = null;
      } catch (Exception notYet) {
        last = notYet;
      }
      if (System.nanoTime() > deadline) throw new AssertionError("timed out waiting for " + what, last);
      Thread.sleep(10);
    }
  }

  static void sleep(long ms) {
    try {
      Thread.sleep(ms);
    } catch (InterruptedException e) {
      Thread.currentThread().interrupt();
      throw new AssertionError("interrupted", e);
    }
  }
}
