package example;

import java.lang.management.ManagementFactory;
import java.lang.management.ThreadMXBean;
import java.util.concurrent.locks.LockSupport;
import org.springframework.beans.factory.annotation.Value;
import org.springframework.boot.SpringApplication;
import org.springframework.boot.autoconfigure.SpringBootApplication;
import org.springframework.web.bind.annotation.GetMapping;
import org.springframework.web.bind.annotation.RestController;

/**
 * A stand-in for a real service, with the two properties that matter under
 * overload: each request needs CPU, and each request holds memory from the
 * moment it arrives until it is answered.
 *
 * <pre>
 *   CPU_MS   CPU work per request (default 5, so each CPU handles ~200/s)
 *   WAIT_MS  time spent waiting on a "dependency" per request (default 20)
 *   HOLD_KB  memory a request holds while it is in flight (default 0)
 * </pre>
 *
 * It knows nothing about loadline. The dependency in pom.xml is all there is.
 */
@SpringBootApplication
@RestController
public class Application {
  private static final ThreadMXBean THREADS = ManagementFactory.getThreadMXBean();

  private final long cpuMs;
  private final long waitMs;
  private final int holdKb;

  Application(@Value("${CPU_MS:5}") long cpuMs, @Value("${WAIT_MS:20}") long waitMs, @Value("${HOLD_KB:0}") int holdKb) {
    this.cpuMs = cpuMs;
    this.waitMs = waitMs;
    this.holdKb = holdKb;
  }

  public static void main(String[] args) {
    SpringApplication.run(Application.class, args);
  }

  @GetMapping("/")
  String serve() {
    // Session, parsed body, entities: whatever a request drags along.
    byte[] held = new byte[holdKb * 1024];
    LockSupport.parkNanos(waitMs * 1_000_000);
    work(cpuMs);
    return "ok " + held.length + "\n";
  }

  /**
   * Uses {@code ms} of CPU, however long that takes. With more requests than
   * CPUs it takes longer, which is what an overload is.
   */
  private static double work(long ms) {
    long end = cpuTime() + ms * 1_000_000;
    double x = 0;
    while (cpuTime() < end) {
      for (int i = 0; i < 10_000; i++) x += Math.sqrt(x + 1);
    }
    return x;
  }

  /** CPU time this thread has used, or the clock where the JVM does not tell. */
  private static long cpuTime() {
    return THREADS.isCurrentThreadCpuTimeSupported() ? THREADS.getCurrentThreadCpuTime() : System.nanoTime();
  }
}
