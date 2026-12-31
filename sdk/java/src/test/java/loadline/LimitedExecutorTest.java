package loadline;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.util.ArrayList;
import java.util.List;
import java.util.OptionalInt;
import java.util.concurrent.Callable;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.ExecutionException;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicInteger;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.Test;

class LimitedExecutorTest {
  private final Loadline loadline = new Loadline(new LoadlineOptions().spawn(false), name -> null);
  private final ExecutorService threads = Executors.newFixedThreadPool(8);

  @AfterEach
  void stop() {
    threads.shutdownNow();
    loadline.stop();
  }

  @Test
  void theTasksOfAThreadPoolAreAPool() throws Exception {
    ExecutorService executor = loadline.executor(threads, "jobs");
    Pool pool = loadline.pool("jobs");
    assertEquals(Profile.THROUGHPUT, pool.options.profile, "background work unless told otherwise");
    pool.setLimit(3, null);

    AtomicInteger running = new AtomicInteger();
    AtomicInteger peak = new AtomicInteger();
    List<Future<Integer>> results = new ArrayList<>();
    for (int i = 0; i < 24; i++) {
      int n = i;
      results.add(
          executor.submit(
              () -> {
                peak.accumulateAndGet(running.incrementAndGet(), Math::max);
                Await.sleep(20);
                running.decrementAndGet();
                return n * 2;
              }));
    }
    for (int i = 0; i < 24; i++) assertEquals(i * 2, results.get(i).get(10, TimeUnit.SECONDS));
    assertEquals(3, peak.get(), "eight threads, three slots");

    Pool.Report report = pool.report();
    assertEquals(24, report.done);
    assertEquals(0, report.rejected, "nothing is turned away: tasks wait");
    assertTrue(report.blocked > 0, "and the waiting is reported as demand");
    assertEquals(3, report.maxInflight);
  }

  @Test
  void itIsStillTheExecutorItWraps() throws Exception {
    ExecutorService executor = loadline.executor(threads, "jobs", new PoolOptions().profile(Profile.LATENCY));
    assertEquals(Profile.LATENCY, loadline.pool("jobs").options.profile);

    // Without a limit everything runs as before.
    assertEquals(OptionalInt.empty(), loadline.pool("jobs").limit());
    List<Callable<String>> tasks = List.of(() -> "a", () -> "b", () -> "c");
    List<String> all = new ArrayList<>();
    for (Future<String> result : executor.invokeAll(tasks)) all.add(result.get());
    assertEquals(List.of("a", "b", "c"), all);
    assertTrue(List.of("a", "b", "c").contains(executor.invokeAny(tasks)));

    // A task that fails gives its slot back, and the failure reaches the caller.
    Future<?> failing =
        executor.submit(
            () -> {
              throw new IllegalStateException("boom");
            });
    ExecutionException failure = assertThrows(ExecutionException.class, () -> failing.get(5, TimeUnit.SECONDS));
    assertEquals("boom", failure.getCause().getMessage());
    Await.until(() -> loadline.pool("jobs").inflight() == 0, 2000, "the slot to come back");

    CountDownLatch ran = new CountDownLatch(1);
    executor.execute(ran::countDown);
    assertTrue(ran.await(5, TimeUnit.SECONDS));

    assertFalse(executor.isShutdown());
    executor.shutdown();
    assertTrue(executor.isShutdown());
    assertTrue(threads.isShutdown());
    assertTrue(executor.awaitTermination(5, TimeUnit.SECONDS));
    assertTrue(executor.isTerminated());
  }

  @Test
  void shuttingDownNowHandsBackTheTasksAsTheyCameAndLetsWaitingOnesGo() throws Exception {
    ExecutorService single = Executors.newFixedThreadPool(2);
    try {
      ExecutorService executor = loadline.executor(single, "jobs");
      Pool pool = loadline.pool("jobs");
      pool.setLimit(1, null);
      CountDownLatch started = new CountDownLatch(1);
      CountDownLatch release = new CountDownLatch(1);
      boolean[] interrupted = new boolean[1];
      CountDownLatch second = new CountDownLatch(1);
      executor.execute(
          () -> {
            started.countDown();
            try {
              release.await();
            } catch (InterruptedException e) {
              // Shut down.
            }
          });
      assertTrue(started.await(5, TimeUnit.SECONDS));
      // Picked up by the second thread, and waiting there for a slot.
      executor.execute(
          () -> {
            interrupted[0] = Thread.currentThread().isInterrupted();
            second.countDown();
          });
      Await.until(() -> pool.waiting() == 1, 2000, "the second task to wait for a slot");
      // Never picked up: both threads are busy.
      Runnable never = () -> {};
      executor.execute(never);

      List<Runnable> left = executor.shutdownNow();
      assertEquals(List.of(never), left, "the task as it was handed in, not a wrapper");
      assertTrue(second.await(5, TimeUnit.SECONDS), "a task interrupted in line starts, as it would have without loadline");
      assertTrue(interrupted[0], "and sees that it was interrupted");
      assertTrue(executor.awaitTermination(5, TimeUnit.SECONDS));
      assertEquals(0, pool.inflight());
    } finally {
      single.shutdownNow();
    }
  }
}
