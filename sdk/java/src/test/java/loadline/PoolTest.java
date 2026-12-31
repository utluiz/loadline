package loadline;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.time.Duration;
import java.util.ArrayList;
import java.util.List;
import java.util.OptionalInt;
import java.util.concurrent.CopyOnWriteArrayList;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.function.Consumer;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.Test;

class PoolTest {
  private final ExecutorService threads = Executors.newCachedThreadPool();

  @AfterEach
  void stopThreads() {
    threads.shutdownNow();
  }

  private static Pool pool(Integer limit) {
    Pool pool = new Pool("jobs", null);
    pool.setLimit(limit, null);
    return pool;
  }

  /** Starts a caller that waits for a slot, and returns once it is in line. */
  private Future<Permit> waiter(Pool pool, Duration timeout, Priority priority) throws Exception {
    int before = pool.waiting();
    Future<Permit> waiting = threads.submit(() -> pool.acquire(timeout, priority));
    Await.until(() -> pool.waiting() == before + 1 || waiting.isDone(), 2000, "a caller to get in line");
    return waiting;
  }

  @Test
  void admitsEverythingWhileThereIsNoLimit() throws Exception {
    Pool pool = pool(null);
    assertEquals(OptionalInt.empty(), pool.limit());
    assertEquals(Integer.MAX_VALUE, pool.available());
    List<Permit> permits = new ArrayList<>();
    for (int i = 0; i < 100; i++) permits.add(pool.acquire(Duration.ZERO));
    assertEquals(100, pool.inflight());
    for (Permit permit : permits) permit.close();
    assertEquals(0, pool.inflight());
    assertEquals(100, pool.report().done);
  }

  @Test
  void neverRunsMoreThanTheLimitAtOnce() throws Exception {
    Pool pool = pool(3);
    AtomicInteger running = new AtomicInteger();
    AtomicInteger peak = new AtomicInteger();
    List<Future<?>> all = new ArrayList<>();
    for (int i = 0; i < 12; i++) {
      all.add(
          threads.submit(
              () -> {
                pool.run(
                    () -> {
                      peak.accumulateAndGet(running.incrementAndGet(), Math::max);
                      Await.sleep(30);
                      running.decrementAndGet();
                    });
                return null;
              }));
    }
    for (Future<?> one : all) one.get(5, TimeUnit.SECONDS);
    assertEquals(3, peak.get());
    assertEquals(0, pool.inflight());
    assertEquals(0, pool.waiting());
  }

  @Test
  void servesWaitersInOrder() throws Exception {
    Pool pool = pool(1);
    Permit held = pool.acquire();
    List<String> order = new CopyOnWriteArrayList<>();
    List<Future<?>> all = new ArrayList<>();
    for (String name : List.of("first", "second", "third")) {
      int before = pool.waiting();
      all.add(threads.submit(() -> pool.call(() -> order.add(name))));
      Await.until(() -> pool.waiting() == before + 1, 2000, name + " to get in line");
    }
    held.close();
    for (Future<?> one : all) one.get(5, TimeUnit.SECONDS);
    assertEquals(List.of("first", "second", "third"), order);
  }

  @Test
  void aSlotIsGivenBackWhenTheWorkThrows() {
    Pool pool = pool(1);
    assertThrows(
        IllegalStateException.class,
        () ->
            pool.run(
                () -> {
                  throw new IllegalStateException("boom");
                }));
    assertEquals(0, pool.inflight());
    assertTrue(pool.tryAcquire().isPresent());
  }

  @Test
  void turnsWorkAwayWhenAskedNotToWaitOrWhenTheWaitRunsOut() throws Exception {
    Pool pool = pool(1);
    Permit held = pool.acquire();

    assertFalse(pool.tryAcquire().isPresent());
    OverloadedException full = assertThrows(OverloadedException.class, () -> pool.tryRun(() -> {}));
    assertEquals(OverloadedException.Reason.FULL, full.reason());
    assertEquals("jobs", full.pool());
    assertEquals("loadline: pool \"jobs\" is at its limit (full)", full.getMessage());
    assertEquals(0, full.getStackTrace().length, "turning work away stays cheap");

    long start = System.nanoTime();
    OverloadedException late = assertThrows(OverloadedException.class, () -> pool.acquire(Duration.ofMillis(60)));
    assertEquals(OverloadedException.Reason.TIMEOUT, late.reason());
    assertTrue(System.nanoTime() - start >= 50_000_000, "waited before giving up");
    assertEquals(0, pool.waiting());

    Pool.Report report = pool.report();
    assertEquals(3, report.blocked);
    assertEquals(3, report.rejected);
    held.close();
  }

  @Test
  void theLineOfCallersWithATimeoutIsShort() throws Exception {
    Pool pool = pool(2);
    Permit one = pool.acquire();
    Permit two = pool.acquire();
    // Room for four in line at this limit; the fifth is told at once.
    List<Future<Permit>> line = new ArrayList<>();
    for (int i = 0; i < 4; i++) line.add(waiter(pool, Duration.ofSeconds(5), Priority.NORMAL));
    long start = System.nanoTime();
    OverloadedException full = assertThrows(OverloadedException.class, () -> pool.acquire(Duration.ofSeconds(5)));
    assertEquals(OverloadedException.Reason.FULL, full.reason());
    assertTrue(System.nanoTime() - start < 1_000_000_000L, "did not wait");
    // A caller with all the time in the world still gets in line.
    Future<Permit> patient = waiter(pool, null, Priority.NORMAL);
    assertEquals(5, pool.waiting());
    one.close();
    two.close();
    for (Future<Permit> waiting : line) waiting.get(5, TimeUnit.SECONDS).close();
    patient.get(5, TimeUnit.SECONDS).close();
    assertEquals(0, pool.inflight());
  }

  @Test
  void criticalWorkMayExceedTheLimitALittleAndLowPriorityStopsShortOfIt() throws Exception {
    assertEquals(11, Priority.CRITICAL.ceiling(10));
    assertEquals(10, Priority.NORMAL.ceiling(10));
    assertEquals(8, Priority.LOW.ceiling(10));
    assertEquals(2, Priority.CRITICAL.ceiling(1));
    assertEquals(1, Priority.LOW.ceiling(1));

    Pool pool = pool(10);
    List<Permit> permits = new ArrayList<>();
    for (int i = 0; i < 8; i++) permits.add(pool.acquire(Duration.ZERO));
    assertFalse(pool.tryAcquire(Priority.LOW).isPresent(), "low priority stops at four fifths");
    for (int i = 0; i < 2; i++) permits.add(pool.acquire(Duration.ZERO));
    assertFalse(pool.tryAcquire().isPresent(), "full for normal work");
    permits.add(pool.tryAcquire(Priority.CRITICAL).orElseThrow());
    assertFalse(pool.tryAcquire(Priority.CRITICAL).isPresent(), "a tenth over, and no more");
    assertEquals(11, pool.inflight());

    // A waiter that cannot be admitted yet does not hold up one that can.
    Future<Permit> low = waiter(pool, null, Priority.LOW);
    Future<Permit> critical = waiter(pool, null, Priority.CRITICAL);
    permits.remove(0).close();
    permits.add(critical.get(5, TimeUnit.SECONDS));
    assertFalse(low.isDone());
    for (Permit permit : permits) permit.close();
    low.get(5, TimeUnit.SECONDS).close();
  }

  @Test
  void aRaisedLimitLetsWaitersInAndALoweredOneWaitsForWorkToFinish() throws Exception {
    Pool pool = pool(1);
    Permit first = pool.acquire();
    Future<Permit> second = waiter(pool, null, Priority.NORMAL);
    Future<Permit> third = waiter(pool, null, Priority.NORMAL);
    pool.setLimit(2, null);
    Permit let = second.get(5, TimeUnit.SECONDS);
    assertFalse(third.isDone());
    assertEquals(2, pool.inflight());

    // Lowering the limit takes nothing away from work in flight.
    pool.setLimit(1, null);
    assertEquals(2, pool.inflight());
    first.close();
    Await.sleep(30);
    assertFalse(third.isDone(), "still one over the new limit");
    let.close();
    third.get(5, TimeUnit.SECONDS).close();

    // No limit at all lets everybody in.
    Permit held = pool.acquire();
    Future<Permit> fourth = waiter(pool, null, Priority.NORMAL);
    pool.setLimit(null, null);
    fourth.get(5, TimeUnit.SECONDS).close();
    held.close();
  }

  @Test
  void anInterruptedWaitLeavesTheLineWithoutTakingASlot() throws Exception {
    Pool pool = pool(1);
    Permit held = pool.acquire();
    CountDownLatch interrupted = new CountDownLatch(1);
    Thread caller =
        new Thread(
            () -> {
              try {
                pool.acquire().close();
              } catch (InterruptedException e) {
                interrupted.countDown();
              }
            });
    caller.start();
    Await.until(() -> pool.waiting() == 1, 2000, "the caller to get in line");
    caller.interrupt();
    assertTrue(interrupted.await(5, TimeUnit.SECONDS));
    assertEquals(0, pool.waiting());
    held.close();
    assertEquals(0, pool.inflight());
    assertEquals(1, pool.available());
  }

  @Test
  void capacityAccountsForWorkBeforeTheFirstLimit() throws Exception {
    Pool pool = pool(null);
    Permit first = pool.acquire();
    assertEquals(1, pool.capacity(2));
    Permit second = pool.acquire();
    Future<Integer> room = threads.submit(() -> pool.capacity(2));
    Await.until(() -> pool.report().blocked > 0, 2000, "the fetch loop to wait");
    assertFalse(room.isDone());
    second.close();
    assertEquals(1, room.get(5, TimeUnit.SECONDS));
    first.close();
    assertEquals(Integer.MAX_VALUE, pool.available());
  }

  @Test
  void capacityTellsAFetchLoopHowMuchToFetchAndWaitsWhenThereIsNoRoom() throws Exception {
    Pool open = pool(null);
    assertEquals(10, open.capacity(10));

    Pool pool = pool(3);
    assertEquals(3, pool.capacity(10));
    assertEquals(2, pool.capacity(2));
    Permit one = pool.acquire();
    Permit two = pool.acquire();
    Permit three = pool.acquire();
    Future<Integer> room = threads.submit(() -> pool.capacity(10));
    Await.sleep(50);
    assertFalse(room.isDone(), "waits while its hands are full");
    one.close();
    assertEquals(1, room.get(5, TimeUnit.SECONDS));
    two.close();
    three.close();
    assertEquals(1, pool.report().blocked, "a loop that had to wait is demand");
  }

  @Test
  void reportsWhatHappenedSinceTheLastReportAndStartsOver() throws Exception {
    Pool pool = pool(4);
    Permit one = pool.acquire();
    Permit two = pool.acquire();
    Await.sleep(40);
    one.close();
    Permit abandoned = pool.acquire();
    abandoned.release(false);
    abandoned.close();

    Pool.Report report = pool.report();
    assertEquals(1, report.done, "work that was abandoned is not counted");
    assertEquals(0, report.blocked);
    assertEquals(0, report.rejected);
    assertEquals(1, report.inflight);
    assertEquals(2, report.maxInflight);
    assertTrue(report.avgInflight > 1 && report.avgInflight <= 2, "time-weighted: " + report.avgInflight);
    assertEquals(1, report.lat.length);
    assertTrue(report.lat[0] >= 35 && report.lat[0] < 2000, "milliseconds: " + report.lat[0]);

    Pool.Report next = pool.report();
    assertEquals(0, next.done);
    assertEquals(1, next.inflight);
    assertEquals(1, next.maxInflight);
    assertEquals(0, next.lat.length);
    two.close();
  }

  @Test
  void keepsASampleOfLatenciesNotAllOfThem() throws Exception {
    Pool pool = pool(null);
    for (int i = 0; i < 1000; i++) pool.acquire().close();
    Pool.Report report = pool.report();
    assertEquals(1000, report.done);
    assertEquals(Pool.SAMPLES, report.lat.length);
  }

  @Test
  void workThatWaitsIsReportedAsDemandNotAsWorkTurnedAway() throws Exception {
    Pool pool = pool(1);
    Permit held = pool.acquire();
    Future<Permit> waiting = waiter(pool, null, Priority.NORMAL);
    held.close();
    waiting.get(5, TimeUnit.SECONDS).close();
    Pool.Report report = pool.report();
    assertEquals(1, report.blocked);
    assertEquals(0, report.rejected);
    assertEquals(2, report.done);
  }

  @Test
  void aWrappedHandlerNeverRunsMoreThanItsPoolAllows() throws Exception {
    Pool pool = pool(2);
    AtomicInteger running = new AtomicInteger();
    AtomicInteger peak = new AtomicInteger();
    List<String> handled = new CopyOnWriteArrayList<>();
    Consumer<String> handle =
        pool.consumer(
            message -> {
              peak.accumulateAndGet(running.incrementAndGet(), Math::max);
              Await.sleep(20);
              handled.add(message);
              running.decrementAndGet();
            });
    List<Future<?>> all = new ArrayList<>();
    for (int i = 0; i < 8; i++) {
      String message = "m" + i;
      all.add(threads.submit(() -> handle.accept(message)));
    }
    for (Future<?> one : all) one.get(5, TimeUnit.SECONDS);
    assertEquals(2, peak.get());
    assertEquals(8, handled.size());
    assertEquals(8, pool.report().done);
  }

  @Test
  void aHandlerWhoseThreadIsInterruptedWhileItWaitsRunsAnyway() throws Exception {
    Pool pool = pool(1);
    Permit held = pool.acquire();
    CountDownLatch ran = new CountDownLatch(1);
    boolean[] flagged = new boolean[1];
    Consumer<String> handle =
        pool.consumer(
            message -> {
              flagged[0] = Thread.currentThread().isInterrupted();
              ran.countDown();
            });
    Thread consumer = new Thread(() -> handle.accept("m"));
    consumer.start();
    Await.until(() -> pool.waiting() == 1, 2000, "the handler to get in line");
    consumer.interrupt();
    assertTrue(ran.await(5, TimeUnit.SECONDS), "loadline does not swallow the message");
    assertTrue(flagged[0], "the handler sees the interrupt");
    held.close();
    assertEquals(0, pool.inflight());
  }

  @Test
  void aPoolThatAProxyLimitsHasNoLimitOfItsOwn() {
    Pool pool = pool(2);
    pool.setLimit(2, "proxy");
    assertEquals("proxy", pool.enforcedBy());
    assertEquals(OptionalInt.empty(), pool.limit());
    pool.setLimit(1, null);
    assertEquals(OptionalInt.empty(), pool.limit(), "still the proxy's business");
    pool.setLimit(1, "sdk");
    assertEquals(OptionalInt.of(1), pool.limit());
    assertEquals("sdk", pool.enforcedBy());
  }
}
