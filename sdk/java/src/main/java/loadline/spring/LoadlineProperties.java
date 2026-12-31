package loadline.spring;

import java.time.Duration;
import java.util.ArrayList;
import java.util.List;
import org.springframework.boot.context.properties.ConfigurationProperties;
import org.springframework.core.Ordered;

/**
 * The {@code loadline.*} properties of a Spring Boot application. None is
 * needed: started under {@code loadline run}, or next to an agent whose
 * socket is in {@code LOADLINE_SOCKET}, the defaults are right.
 *
 * <p>The agent is configured through environment variables of the same
 * family ({@code LOADLINE_LISTEN}, {@code LOADLINE_HTTP}, ...), which Spring
 * Boot offers to these properties too. A value that does not fit is ignored
 * rather than stopping the application.
 */
@ConfigurationProperties(prefix = "loadline", ignoreInvalidFields = true)
public class LoadlineProperties {
  /** Whether to connect to the loadline agent and limit anything at all. */
  private boolean enabled = true;

  /** Unix socket of the agent. Set by `loadline run`; otherwise the LOADLINE_SOCKET environment variable. */
  private String socket;

  /** Whether to start an agent when there is none to connect to and a loadline binary is on the PATH. */
  private boolean spawn = true;

  /** How strict to be about latency: latency, balanced or throughput. By default the agent's profile. */
  private String profile;

  /** Service name in metrics, for an agent this application starts. By default spring.application.name. */
  private String name;

  /** Whether to report the JVM's heap, garbage collection, thread and CPU readings. */
  private boolean runtime = true;

  /** How long limits are kept after the agent goes away. */
  private Duration hold = Duration.ofSeconds(5);

  /** Whether to log connection events to standard error. */
  private boolean debug;

  /** The number of threads this JVM must stay under. Unset, the thread count is reported but not acted on. */
  private Integer maxThreads;

  private final Http http = new Http();

  public boolean isEnabled() {
    return enabled;
  }

  public void setEnabled(boolean enabled) {
    this.enabled = enabled;
  }

  public String getSocket() {
    return socket;
  }

  public void setSocket(String socket) {
    this.socket = socket;
  }

  public boolean isSpawn() {
    return spawn;
  }

  public void setSpawn(boolean spawn) {
    this.spawn = spawn;
  }

  public String getProfile() {
    return profile;
  }

  public void setProfile(String profile) {
    this.profile = profile;
  }

  public String getName() {
    return name;
  }

  public void setName(String name) {
    this.name = name;
  }

  public boolean isRuntime() {
    return runtime;
  }

  public void setRuntime(boolean runtime) {
    this.runtime = runtime;
  }

  public Duration getHold() {
    return hold;
  }

  public void setHold(Duration hold) {
    this.hold = hold;
  }

  public boolean isDebug() {
    return debug;
  }

  public void setDebug(boolean debug) {
    this.debug = debug;
  }

  public Integer getMaxThreads() {
    return maxThreads;
  }

  public void setMaxThreads(Integer maxThreads) {
    this.maxThreads = maxThreads;
  }

  public Http getHttp() {
    return http;
  }

  /** The filter that limits HTTP requests. */
  public static class Http {
    /** Whether to limit HTTP requests in this process. Behind `loadline run --listen` the proxy does, whatever this says. */
    private boolean enabled = true;

    /** Name of the pool the requests are counted in. */
    private String pool = "http";

    /** Profile of the pool: latency, balanced or throughput. By default the agent's profile. */
    private String profile;

    /** Never allow more concurrent requests than this, across processes. */
    private Integer max;

    /** Never limit below this. */
    private Integer min;

    /** How long a request may wait for a slot before it is turned away. By default 100ms, 500ms or 5s by profile. */
    private Duration queueTimeout;

    /** Status for requests that are turned away. */
    private int shedStatus = 503;

    /** Paths of health checks, after the context path. They are admitted ahead of other traffic. */
    private List<String> healthPaths = new ArrayList<>();

    /** Where the filter sits among the other filters. Early, so that a request that is turned away costs nothing. */
    private int order = Ordered.HIGHEST_PRECEDENCE + 10;

    public boolean isEnabled() {
      return enabled;
    }

    public void setEnabled(boolean enabled) {
      this.enabled = enabled;
    }

    public String getPool() {
      return pool;
    }

    public void setPool(String pool) {
      this.pool = pool;
    }

    public String getProfile() {
      return profile;
    }

    public void setProfile(String profile) {
      this.profile = profile;
    }

    public Integer getMax() {
      return max;
    }

    public void setMax(Integer max) {
      this.max = max;
    }

    public Integer getMin() {
      return min;
    }

    public void setMin(Integer min) {
      this.min = min;
    }

    public Duration getQueueTimeout() {
      return queueTimeout;
    }

    public void setQueueTimeout(Duration queueTimeout) {
      this.queueTimeout = queueTimeout;
    }

    public int getShedStatus() {
      return shedStatus;
    }

    public void setShedStatus(int shedStatus) {
      this.shedStatus = shedStatus;
    }

    public List<String> getHealthPaths() {
      return healthPaths;
    }

    public void setHealthPaths(List<String> healthPaths) {
      this.healthPaths = healthPaths;
    }

    public int getOrder() {
      return order;
    }

    public void setOrder(int order) {
      this.order = order;
    }
  }
}
