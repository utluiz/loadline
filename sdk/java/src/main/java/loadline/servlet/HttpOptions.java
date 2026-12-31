package loadline.servlet;

import jakarta.servlet.http.HttpServletRequest;
import java.time.Duration;
import java.util.List;
import java.util.function.Function;
import loadline.Priority;
import loadline.Profile;

/**
 * How {@link LoadlineFilter} treats requests. Everything is optional.
 *
 * <pre>{@code
 * new HttpOptions()
 *     .healthPaths(List.of("/healthz"))
 *     .priority(request -> request.getRequestURI().startsWith("/batch") ? Priority.LOW : null);
 * }</pre>
 */
public final class HttpOptions {
  String pool = "http";
  Profile profile;
  Integer max;
  Integer min;
  Duration queueTimeout;
  int shedStatus = 503;
  List<String> healthPaths = List.of();
  Function<HttpServletRequest, Priority> priority;

  /** Pool name. Default {@code http}. */
  public HttpOptions pool(String pool) {
    if (pool != null && !pool.isEmpty()) this.pool = pool;
    return this;
  }

  /** How strict to be about latency. Default: the agent's profile. */
  public HttpOptions profile(Profile profile) {
    this.profile = profile;
    return this;
  }

  /** Never allow more concurrent requests than this, across processes. */
  public HttpOptions max(Integer max) {
    this.max = max;
    return this;
  }

  /** Never limit below this. */
  public HttpOptions min(Integer min) {
    this.min = min;
    return this;
  }

  /**
   * How long a request may wait for a slot before it is turned away.
   * Default: 100 ms, 500 ms or 5 s for the {@code latency}, {@code balanced}
   * and {@code throughput} profiles.
   */
  public HttpOptions queueTimeout(Duration queueTimeout) {
    this.queueTimeout = queueTimeout;
    return this;
  }

  /** Status for requests that are turned away. Default 503. */
  public HttpOptions shedStatus(int shedStatus) {
    if (shedStatus >= 400 && shedStatus <= 599) this.shedStatus = shedStatus;
    return this;
  }

  /**
   * Paths of health checks, within the application (after its context path).
   * They are admitted ahead of other traffic: a node that is turning work
   * away is healthy and must not be taken out for being busy.
   */
  public HttpOptions healthPaths(List<String> healthPaths) {
    this.healthPaths = healthPaths == null ? List.of() : List.copyOf(healthPaths);
    return this;
  }

  /** Chooses a priority per request. Return {@code null} for the default. */
  public HttpOptions priority(Function<HttpServletRequest, Priority> priority) {
    this.priority = priority;
    return this;
  }
}
