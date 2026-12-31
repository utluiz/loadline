package loadline;

import java.time.Duration;
import java.util.ArrayDeque;
import java.util.Iterator;
import java.util.Objects;
import java.util.Optional;
import java.util.OptionalInt;
import java.util.concurrent.Callable;
import java.util.concurrent.ThreadLocalRandom;
import java.util.concurrent.locks.Condition;
import java.util.concurrent.locks.ReentrantLock;
import java.util.function.Consumer;

/**
 * One class of work with its own limit: the messages of one queue, the
 * requests of one server, the tasks of one thread pool.
 *
 * <p>The agent decides the limit; the pool enforces it here, in the process
 * doing the work, so that admitting work is a counter comparison and costs no
 * round trip. While there is no limit (no agent, or an agent that sees no
 * reason for one) everything is admitted at once.
 *
 * <p>Pools are created with {@link Loadline#pool(String)} and are safe to use
 * from any number of threads, virtual ones included.
 */
public final class Pool {
  /** Latency samples kept per report. The agent needs a sample, not all of them. */
  static final int SAMPLES = 256;

  private static final int NO_LIMIT = -1;

  enum Outcome {
    ADMITTED,
    FULL,
    TIMEOUT
  }

  /** What happened since the previous report, in the shape the agent expects. */
  static final class Report {
    final long done;
    final long blocked;
    final long rejected;
    final int inflight;
    final int maxInflight;
    final double avgInflight;
    final double[] lat;

    Report(long done, long blocked, long rejected, int inflight, int maxInflight, double avgInflight, double[] lat) {
      this.done = done;
      this.blocked = blocked;
      this.rejected = rejected;
      this.inflight = inflight;
      this.maxInflight = maxInflight;
      this.avgInflight = avgInflight;
      this.lat = lat;
    }
  }

  private static final class Waiter {
    final Priority priority;
    final Condition slot;
    boolean admitted;

    Waiter(Priority priority, Condition slot) {
      this.priority = priority;
      this.slot = slot;
    }
  }

  private final String name;
  final PoolOptions options;

  // A lock, not `synchronized`: a virtual thread that waits for a slot must
  // not pin its carrier (it would on Java 21 to 23).
  private final ReentrantLock lock = new ReentrantLock();
  private final Condition room = lock.newCondition();
  private final ArrayDeque<Waiter> waiters = new ArrayDeque<>();
  private final int[] waitingBy = new int[Priority.values().length];

  // Written under the lock; the volatile ones are read without it.
  private volatile int limit = NO_LIMIT;
  private volatile boolean proxied;
  private volatile int inflight;
  private volatile int waiting;
  private long since = System.nanoTime();
  private long windowStart = since;
  private double area;
  private int max;
  private long done;
  private long blocked;
  private long rejected;
  private double[] lat = new double[SAMPLES];
  private int kept;
  private long seen;

  /** The connection on which the agent was last told about this pool: {@code Loadline.generation}. */
  volatile int declaredIn = -1;

  Pool(String name, PoolOptions options) {
    this.name = Objects.requireNonNull(name, "name");
    this.options = options == null ? new PoolOptions() : options;
  }

  public String name() {
    return name;
  }

  /** Concurrent work allowed in this process. Empty while there is no limit. */
  public OptionalInt limit() {
    int limit = this.limit;
    return limit < 0 ? OptionalInt.empty() : OptionalInt.of(limit);
  }

  /** Work in flight now. */
  public int inflight() {
    return inflight;
  }

  /** Callers waiting for a slot. */
  public int waiting() {
    return waiting;
  }

  /** Slots free right now. {@link Integer#MAX_VALUE} while there is no limit. */
  public int available() {
    int limit = this.limit;
    return limit < 0 ? Integer.MAX_VALUE : Math.max(0, limit - inflight);
  }

  /**
   * Who holds this pool to its limit: {@code "sdk"}, or {@code "proxy"} when
   * a loadline proxy in front of the process already does and this pool
   * therefore lets everything through.
   */
  public String enforcedBy() {
    return proxied ? "proxy" : "sdk";
  }

  /**
   * Takes a slot, waiting for one as long as it takes. This is what a queue
   * consumer wants: work waits instead of failing.
   */
  public Permit acquire() throws InterruptedException {
    return acquire(null, Priority.NORMAL);
  }

  /**
   * Takes a slot, waiting at most {@code timeout} for one.
   *
   * @throws OverloadedException if none came up in time, or if the line of
   *     callers already waiting is too long for one to be likely
   */
  public Permit acquire(Duration timeout) throws InterruptedException {
    return acquire(timeout, Priority.NORMAL);
  }

  /**
   * Takes a slot for work of the given priority. A {@code null} timeout waits
   * as long as it takes.
   *
   * @throws OverloadedException if {@code timeout} is given and no slot came up in time
   */
  public Permit acquire(Duration timeout, Priority priority) throws InterruptedException {
    Outcome outcome = enter(priority == null ? Priority.NORMAL : priority, nanos(timeout));
    if (outcome != Outcome.ADMITTED) throw overloaded(outcome);
    return new Permit(this, System.nanoTime());
  }

  /** Takes a slot if one is free right now. Never waits. */
  public Optional<Permit> tryAcquire() {
    return tryAcquire(Priority.NORMAL);
  }

  /** Takes a slot for work of the given priority if one is free right now. Never waits. */
  public Optional<Permit> tryAcquire(Priority priority) {
    Outcome outcome;
    try {
      outcome = enter(priority == null ? Priority.NORMAL : priority, 0);
    } catch (InterruptedException impossible) {
      // A wait of zero does not wait.
      Thread.currentThread().interrupt();
      return Optional.empty();
    }
    return outcome == Outcome.ADMITTED ? Optional.of(new Permit(this, System.nanoTime())) : Optional.empty();
  }

  /** Runs {@code work} in a slot, waiting for one as long as it takes. */
  public <T> T call(Callable<T> work) throws Exception {
    return call(work, null);
  }

  /**
   * Runs {@code work} in a slot, waiting at most {@code timeout} for one.
   *
   * @throws OverloadedException if no slot came up in time; {@code work} was not started
   */
  public <T> T call(Callable<T> work, Duration timeout) throws Exception {
    Permit permit = acquire(timeout, Priority.NORMAL);
    try {
      return work.call();
    } finally {
      permit.close();
    }
  }

  /** Runs {@code work} in a slot, waiting for one as long as it takes. */
  public void run(Runnable work) throws InterruptedException {
    run(work, null);
  }

  /**
   * Runs {@code work} in a slot, waiting at most {@code timeout} for one.
   *
   * @throws OverloadedException if no slot came up in time; {@code work} was not started
   */
  public void run(Runnable work, Duration timeout) throws InterruptedException {
    Permit permit = acquire(timeout, Priority.NORMAL);
    try {
      work.run();
    } finally {
      permit.close();
    }
  }

  /**
   * Runs {@code work} if a slot is free right now.
   *
   * @throws OverloadedException otherwise; {@code work} was not started
   */
  public <T> T tryCall(Callable<T> work) throws Exception {
    Permit permit = tryAcquire().orElseThrow(() -> overloaded(Outcome.FULL));
    try {
      return work.call();
    } finally {
      permit.close();
    }
  }

  /**
   * Runs {@code work} if a slot is free right now.
   *
   * @throws OverloadedException otherwise; {@code work} was not started
   */
  public void tryRun(Runnable work) {
    Permit permit = tryAcquire().orElseThrow(() -> overloaded(Outcome.FULL));
    try {
      work.run();
    } finally {
      permit.close();
    }
  }

  /**
   * Waits until at least one slot is free and returns how many are, at most
   * {@code max}. For loops that fetch work: ask how much to fetch, then
   * fetch. Work that is fetched and left waiting in memory is the usual way
   * a slow consumer becomes an overloaded one.
   *
   * <p>Until the first limit, work in flight counts against {@code max}.
   * The slots are not reserved: run what was fetched with {@link #run} or
   * {@link #call}.
   */
  public int capacity(int max) throws InterruptedException {
    int most = Math.max(1, max);
    lock.lockInterruptibly();
    try {
      if (fetchRoom(most) <= 0) {
        blocked++;
        do {
          room.await();
        } while (fetchRoom(most) <= 0);
      }
      return fetchRoom(most);
    } finally {
      lock.unlock();
    }
  }

  // Before the first limit, the fetch loop supplies its own bound.
  private int fetchRoom(int most) {
    return limit == NO_LIMIT ? Math.max(0, most - inflight) : Math.min(most, available());
  }

  /**
   * Wraps a message handler so that every call runs in a slot of this pool.
   * A call that finds the pool full waits, which is how a consumer slows
   * down: it stops asking for more while its hands are full.
   *
   * <p>If the thread is interrupted while it waits, the handler runs at once
   * with the interrupt still set, as it would have without loadline.
   */
  public <T> Consumer<T> consumer(Consumer<T> handler) {
    Objects.requireNonNull(handler, "handler");
    return message -> {
      Permit permit = null;
      try {
        permit = acquire(null, Priority.NORMAL);
      } catch (InterruptedException e) {
        Thread.currentThread().interrupt();
      } catch (RuntimeException e) {
        // Instrumentation never breaks the service.
      }
      try {
        handler.accept(message);
      } finally {
        if (permit != null) permit.close();
      }
    };
  }

  // -- internals, shared with the servlet filter and the executor -------------

  private OverloadedException overloaded(Outcome outcome) {
    return new OverloadedException(
        name, outcome == Outcome.TIMEOUT ? OverloadedException.Reason.TIMEOUT : OverloadedException.Reason.FULL);
  }

  /** A wait in nanoseconds: {@code Long.MAX_VALUE} is no bound, zero is no wait. */
  static long nanos(Duration timeout) {
    if (timeout == null) return Long.MAX_VALUE;
    if (timeout.isNegative()) return 0;
    try {
      return timeout.toNanos();
    } catch (ArithmeticException tooLong) {
      return Long.MAX_VALUE;
    }
  }

  private boolean admissible(Priority priority) {
    int limit = this.limit;
    return limit < 0 || inflight < priority.ceiling(limit);
  }

  private void advance() {
    long now = System.nanoTime();
    area += (double) inflight * (now - since);
    since = now;
  }

  private void admit() {
    advance();
    inflight++;
    if (inflight > max) max = inflight;
  }

  /**
   * Admits the caller now, or waits up to {@code timeoutNanos} for a slot
   * ({@code Long.MAX_VALUE}: as long as it takes).
   */
  Outcome enter(Priority priority, long timeoutNanos) throws InterruptedException {
    lock.lock();
    try {
      if (admissible(priority)) {
        admit();
        return Outcome.ADMITTED;
      }
      blocked++;
      boolean bounded = timeoutNanos != Long.MAX_VALUE;
      if (bounded) {
        // Waiting rides out a burst. A long line only turns overload into
        // latency, so the line is short relative to the limit.
        int line = Math.max(limit / 2, 4);
        if (timeoutNanos <= 0 || waiters.size() >= line) {
          rejected++;
          return Outcome.FULL;
        }
      }
      Waiter waiter = new Waiter(priority, lock.newCondition());
      waiters.add(waiter);
      waitingBy[priority.ordinal()]++;
      waiting = waiters.size();
      try {
        long left = timeoutNanos;
        while (!waiter.admitted) {
          if (!bounded) {
            waiter.slot.await();
          } else if (left <= 0) {
            break;
          } else {
            left = waiter.slot.awaitNanos(left);
          }
        }
      } catch (InterruptedException e) {
        if (waiter.admitted) {
          // Admitted and interrupted in the same moment: the slot goes back.
          release(false, 0);
        } else {
          forget(waiter);
        }
        throw e;
      }
      if (waiter.admitted) return Outcome.ADMITTED;
      forget(waiter);
      rejected++;
      return Outcome.TIMEOUT;
    } finally {
      lock.unlock();
    }
  }

  private void forget(Waiter waiter) {
    if (waiters.remove(waiter)) {
      waitingBy[waiter.priority.ordinal()]--;
      waiting = waiters.size();
    }
  }

  /** Gives a slot back. `start` is when the work began, as `System.nanoTime()`. */
  void leave(long start, boolean record) {
    lock.lock();
    try {
      release(record, start);
    } finally {
      lock.unlock();
    }
  }

  private void release(boolean record, long start) {
    advance();
    if (inflight > 0) inflight--;
    if (record) {
      done++;
      double ms = Math.round((since - start) / 1e4) / 100.0;
      // Reservoir sampling: every completion has the same chance to be kept.
      seen++;
      if (kept < SAMPLES) {
        lat[kept++] = ms;
      } else {
        long i = ThreadLocalRandom.current().nextLong(seen);
        if (i < SAMPLES) lat[(int) i] = ms;
      }
    }
    wake();
  }

  private boolean someoneCanEnter() {
    for (Priority priority : Priority.values()) {
      if (waitingBy[priority.ordinal()] > 0 && admissible(priority)) return true;
    }
    return false;
  }

  /** Hands free slots to waiters. One that cannot be admitted yet does not hold up the rest. */
  private void wake() {
    if (!waiters.isEmpty()) {
      Iterator<Waiter> line = waiters.iterator();
      while (line.hasNext() && someoneCanEnter()) {
        Waiter waiter = line.next();
        if (!admissible(waiter.priority)) continue;
        line.remove();
        waitingBy[waiter.priority.ordinal()]--;
        admit();
        waiter.admitted = true;
        waiter.slot.signal();
      }
      waiting = waiters.size();
    }
    if (available() > 0) room.signalAll();
  }

  boolean proxied() {
    return proxied;
  }

  /** A new connection: whether a proxy limits this pool is for the agent to say again. */
  void enforcedBySdk() {
    lock.lock();
    try {
      proxied = false;
    } finally {
      lock.unlock();
    }
  }

  /**
   * Applies a limit from the agent. {@code null} is no limit; {@code
   * enforcedBy} is left as it was when {@code null}.
   */
  void setLimit(Integer limit, String enforcedBy) {
    lock.lock();
    try {
      if (enforcedBy != null) proxied = "proxy".equals(enforcedBy);
      int next = proxied || limit == null ? NO_LIMIT : Math.max(1, limit);
      if (next == this.limit) return;
      this.limit = next;
      wake();
    } finally {
      lock.unlock();
    }
  }

  /** Closes the current window and returns what happened in it. */
  Report report() {
    lock.lock();
    try {
      advance();
      double elapsed = Math.max(1e3, since - windowStart);
      double[] sample = new double[kept];
      System.arraycopy(lat, 0, sample, 0, kept);
      Report report =
          new Report(
              done,
              blocked,
              rejected,
              inflight,
              Math.max(max, inflight),
              Math.round(area / elapsed * 1000) / 1000.0,
              sample);
      windowStart = since;
      area = 0;
      max = inflight;
      done = 0;
      blocked = 0;
      rejected = 0;
      kept = 0;
      seen = 0;
      return report;
    } finally {
      lock.unlock();
    }
  }
}
