package loadline;

import java.util.ArrayList;
import java.util.List;
import java.util.Objects;
import java.util.concurrent.AbstractExecutorService;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.TimeUnit;

/**
 * An executor whose tasks are a pool of loadline's: each one takes a slot
 * for as long as it runs.
 *
 * <p>The slot is taken on the thread that picked the task up, so a task that
 * finds the pool full waits there, and tasks behind it wait in the executor's
 * own queue as they always did. Nothing is rejected.
 */
final class LimitedExecutor extends AbstractExecutorService {
  private final ExecutorService delegate;
  private final Pool pool;

  LimitedExecutor(ExecutorService delegate, Pool pool) {
    this.delegate = Objects.requireNonNull(delegate, "delegate");
    this.pool = pool;
  }

  private final class Task implements Runnable {
    private final Runnable work;

    Task(Runnable work) {
      this.work = work;
    }

    @Override
    public void run() {
      Permit permit = null;
      try {
        permit = pool.acquire();
      } catch (InterruptedException e) {
        // The executor is shutting down, or the task was cancelled. It
        // starts at once with the interrupt still set, as it would have
        // without loadline, and decides for itself.
        Thread.currentThread().interrupt();
      } catch (RuntimeException e) {
        // Instrumentation never breaks the service.
      }
      try {
        work.run();
      } finally {
        if (permit != null) permit.close();
      }
    }
  }

  @Override
  public void execute(Runnable command) {
    delegate.execute(new Task(Objects.requireNonNull(command, "command")));
  }

  @Override
  public void shutdown() {
    delegate.shutdown();
  }

  /** The tasks that never started are returned as they were handed in. */
  @Override
  public List<Runnable> shutdownNow() {
    List<Runnable> waiting = new ArrayList<>();
    for (Runnable task : delegate.shutdownNow()) {
      waiting.add(task instanceof Task ? ((Task) task).work : task);
    }
    return waiting;
  }

  @Override
  public boolean isShutdown() {
    return delegate.isShutdown();
  }

  @Override
  public boolean isTerminated() {
    return delegate.isTerminated();
  }

  @Override
  public boolean awaitTermination(long timeout, TimeUnit unit) throws InterruptedException {
    return delegate.awaitTermination(timeout, unit);
  }

  @Override
  public String toString() {
    return "loadline[" + pool.name() + "] " + delegate;
  }
}
