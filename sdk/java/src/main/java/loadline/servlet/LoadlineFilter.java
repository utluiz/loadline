package loadline.servlet;

import jakarta.servlet.AsyncEvent;
import jakarta.servlet.AsyncListener;
import jakarta.servlet.Filter;
import jakarta.servlet.FilterChain;
import jakarta.servlet.FilterConfig;
import jakarta.servlet.ServletException;
import jakarta.servlet.ServletRequest;
import jakarta.servlet.ServletResponse;
import jakarta.servlet.http.HttpServletRequest;
import jakarta.servlet.http.HttpServletResponse;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.time.Duration;
import java.util.ArrayList;
import java.util.List;
import loadline.Loadline;
import loadline.OverloadedException;
import loadline.Permit;
import loadline.Pool;
import loadline.PoolOptions;
import loadline.Priority;
import loadline.Profile;

/**
 * Admission control for the HTTP requests of a servlet container, for
 * services that do not have the loadline proxy in front of them.
 *
 * <p>Every request takes a slot of the {@code http} pool for as long as it
 * is being handled. A request beyond the limit waits briefly and is then
 * answered {@code 503} with {@code Retry-After}, instead of being accepted
 * and making every request slow. Behind {@code loadline run --listen} the
 * proxy already does this, and the filter lets everything through.
 *
 * <p>Put it first in the chain, so that a request that is turned away has
 * cost nothing yet. Spring Boot does so by itself ({@code
 * loadline.spring.LoadlineAutoConfiguration}); elsewhere:
 *
 * <pre>{@code
 * <filter>
 *   <filter-name>loadline</filter-name>
 *   <filter-class>loadline.servlet.LoadlineFilter</filter-class>
 *   <async-supported>true</async-supported>
 * </filter>
 * <filter-mapping>
 *   <filter-name>loadline</filter-name>
 *   <url-pattern>/*</url-pattern>
 * </filter-mapping>
 * }</pre>
 *
 * <p>Initialisation parameters, all optional: {@code pool}, {@code profile},
 * {@code queue-timeout-ms}, {@code shed-status}, {@code health-paths}
 * (separated by commas), {@code max}, {@code min}.
 */
public class LoadlineFilter implements Filter {
  /** Health checkers. They are admitted ahead of other traffic. */
  private static final String[] PROBES = {"ELB-HealthChecker", "kube-probe", "GoogleHC"};

  /** Marks a request that has been counted, so that a second pass through the chain is not. */
  private static final String TRACKED = "loadline.tracked";

  private static final byte[] SHED = "overloaded, retry shortly\n".getBytes(StandardCharsets.US_ASCII);

  private final Loadline loadline;
  private final HttpOptions options;
  private volatile Pool pool;

  /** Limits with the instance of this process and the defaults. */
  public LoadlineFilter() {
    this(Loadline.get(), new HttpOptions());
  }

  public LoadlineFilter(Loadline loadline, HttpOptions options) {
    this.loadline = loadline == null ? Loadline.get() : loadline;
    this.options = options == null ? new HttpOptions() : options;
  }

  @Override
  public void init(FilterConfig config) {
    try {
      if (config != null) configure(config);
      pool();
    } catch (RuntimeException | LinkageError ignored) {
      // A filter that cannot set itself up lets everything through.
    }
  }

  private void configure(FilterConfig config) {
    options.pool(config.getInitParameter("pool"));
    Profile profile = Profile.parse(config.getInitParameter("profile"));
    if (profile != null) options.profile(profile);
    Integer wait = number(config.getInitParameter("queue-timeout-ms"));
    if (wait != null) options.queueTimeout(Duration.ofMillis(Math.max(0, wait)));
    Integer status = number(config.getInitParameter("shed-status"));
    if (status != null) options.shedStatus(status);
    Integer max = number(config.getInitParameter("max"));
    if (max != null) options.max(max);
    Integer min = number(config.getInitParameter("min"));
    if (min != null) options.min(min);
    String paths = config.getInitParameter("health-paths");
    if (paths != null) {
      List<String> list = new ArrayList<>();
      for (String path : paths.split(",")) if (!path.isBlank()) list.add(path.trim());
      options.healthPaths(list);
    }
  }

  private static Integer number(String text) {
    try {
      return text == null ? null : Integer.valueOf(text.trim());
    } catch (NumberFormatException notANumber) {
      return null;
    }
  }

  /** The pool this filter limits with. */
  public Pool pool() {
    Pool pool = this.pool;
    if (pool == null) {
      PoolOptions declared = new PoolOptions().profile(options.profile);
      if (options.max != null) declared.max(options.max);
      if (options.min != null) declared.min(options.min);
      pool = loadline.pool(options.pool, declared);
      this.pool = pool;
    }
    return pool;
  }

  private Duration queueTimeout() {
    if (options.queueTimeout != null) return options.queueTimeout;
    switch (loadline.profile(options.profile)) {
      case LATENCY:
        return Duration.ofMillis(100);
      case THROUGHPUT:
        return Duration.ofSeconds(5);
      default:
        return Duration.ofMillis(500);
    }
  }

  private Priority classify(HttpServletRequest request) {
    if (options.priority != null) {
      Priority chosen = options.priority.apply(request);
      if (chosen != null) return chosen;
    }
    String agent = request.getHeader("User-Agent");
    if (options.healthPaths.isEmpty() && agent != null) {
      for (String probe : PROBES) if (agent.startsWith(probe)) return Priority.CRITICAL;
    }
    if (!options.healthPaths.isEmpty()) {
      String path = request.getRequestURI();
      String context = request.getContextPath();
      if (path != null && context != null && !context.isEmpty() && path.startsWith(context)) {
        path = path.substring(context.length());
      }
      if (options.healthPaths.contains(path)) return Priority.CRITICAL;
    }
    return Priority.NORMAL;
  }

  @Override
  public void doFilter(ServletRequest request, ServletResponse response, FilterChain chain)
      throws IOException, ServletException {
    Permit permit = null;
    boolean shed = false;
    try {
      if (request instanceof HttpServletRequest http
          && response instanceof HttpServletResponse
          && request.getAttribute(TRACKED) == null) {
        Pool pool = pool();
        if (!"proxy".equals(pool.enforcedBy())) {
          request.setAttribute(TRACKED, Boolean.TRUE);
          try {
            permit = pool.acquire(queueTimeout(), classify(http));
          } catch (OverloadedException full) {
            shed = true;
          } catch (InterruptedException stopping) {
            // The container is shutting down. The request goes ahead.
            Thread.currentThread().interrupt();
          }
        }
      }
    } catch (RuntimeException | LinkageError ignored) {
      // Instrumentation never breaks the service: the request goes ahead.
    }
    if (shed) {
      shed((HttpServletResponse) response);
      return;
    }
    if (permit == null) {
      chain.doFilter(request, response);
      return;
    }
    try {
      chain.doFilter(request, response);
    } finally {
      if (!later(request, response, permit)) permit.close();
    }
  }

  /**
   * Holds on to the slot of a request that is being answered asynchronously
   * until the answer is complete. Returns whether it does.
   */
  private static boolean later(ServletRequest request, ServletResponse response, Permit permit) {
    try {
      if (!request.isAsyncStarted()) return false;
      // An event stream stays open for as long as the client listens. Its
      // slot is given back once the stream has started.
      String type = response.getContentType();
      if (type != null && type.startsWith("text/event-stream")) return false;
      request.getAsyncContext().addListener(new Finish(permit));
      return true;
    } catch (RuntimeException over) {
      // The asynchronous part ended before it could be watched.
      return false;
    }
  }

  private static final class Finish implements AsyncListener {
    private final Permit permit;

    Finish(Permit permit) {
      this.permit = permit;
    }

    @Override
    public void onComplete(AsyncEvent event) {
      permit.close();
    }

    @Override
    public void onTimeout(AsyncEvent event) {
      // The container completes the request next, which gives the slot back.
    }

    @Override
    public void onError(AsyncEvent event) {
      // The client went away, most of the time. That frees the slot but
      // says nothing about how long the work takes.
      permit.release(false);
    }

    @Override
    public void onStartAsync(AsyncEvent event) {
      // Starting again drops the listeners; this one has to stay.
      try {
        event.getAsyncContext().addListener(this);
      } catch (RuntimeException over) {
        permit.close();
      }
    }
  }

  private void shed(HttpServletResponse response) {
    try {
      if (response.isCommitted()) return;
      response.setStatus(options.shedStatus);
      response.setHeader("Retry-After", "1");
      response.setHeader("X-Loadline", "shed");
      response.setContentType("text/plain");
      response.setContentLength(SHED.length);
      response.getOutputStream().write(SHED);
    } catch (IOException | RuntimeException gone) {
      // The client went away while it waited.
    }
  }
}
