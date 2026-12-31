package loadline;

import java.nio.file.Path;
import java.time.Duration;

/**
 * How the SDK finds and talks to the agent. Everything is optional; what is
 * not set here comes from the environment, and then from the defaults.
 *
 * <pre>{@code
 * Loadline.get().start(new LoadlineOptions().profile(Profile.LATENCY).name("orders"));
 * }</pre>
 */
public final class LoadlineOptions {
  Path socket;
  Boolean spawn;
  Profile profile;
  String name;
  Boolean runtime;
  Duration hold;
  Duration reportInterval;
  Boolean debug;
  Integer maxThreads;

  /** Unix socket of the agent. Default: {@code LOADLINE_SOCKET}. */
  public LoadlineOptions socket(Path socket) {
    this.socket = socket;
    return this;
  }

  /** Start an agent when there is none to connect to. Default {@code true}. */
  public LoadlineOptions spawn(boolean spawn) {
    this.spawn = spawn;
    return this;
  }

  /** Profile for an agent this SDK starts, and for how long HTTP requests may wait. */
  public LoadlineOptions profile(Profile profile) {
    this.profile = profile;
    return this;
  }

  /** Service name in metrics, for an agent this SDK starts. */
  public LoadlineOptions name(String name) {
    this.name = name;
    return this;
  }

  /** Report heap, garbage collection, thread and CPU readings. Default {@code true}. */
  public LoadlineOptions runtime(boolean runtime) {
    this.runtime = runtime;
    return this;
  }

  /** How long limits are kept after the agent goes away. Default five seconds. */
  public LoadlineOptions hold(Duration hold) {
    this.hold = hold;
    return this;
  }

  /** How often to report. By default the agent decides (four times a second). */
  public LoadlineOptions reportInterval(Duration reportInterval) {
    this.reportInterval = reportInterval;
    return this;
  }

  /** Log connection events to standard error. Also switched on by {@code LOADLINE_DEBUG=1}. */
  public LoadlineOptions debug(boolean debug) {
    this.debug = debug;
    return this;
  }

  /**
   * The number of threads this JVM must stay under. With it, loadline is told
   * how close the thread count is to that number and backs off as it gets
   * there. Default: {@code LOADLINE_MAX_THREADS}, or no such signal.
   */
  public LoadlineOptions maxThreads(int maxThreads) {
    this.maxThreads = maxThreads;
    return this;
  }

  /** Takes over what {@code other} sets. */
  void merge(LoadlineOptions other) {
    if (other == null) return;
    if (other.socket != null) socket = other.socket;
    if (other.spawn != null) spawn = other.spawn;
    if (other.profile != null) profile = other.profile;
    if (other.name != null) name = other.name;
    if (other.runtime != null) runtime = other.runtime;
    if (other.hold != null) hold = other.hold;
    if (other.reportInterval != null) reportInterval = other.reportInterval;
    if (other.debug != null) debug = other.debug;
    if (other.maxThreads != null) maxThreads = other.maxThreads;
  }
}
