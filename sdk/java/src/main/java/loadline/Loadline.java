package loadline;

import java.lang.management.ManagementFactory;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.HashSet;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Objects;
import java.util.Set;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.RejectedExecutionException;
import java.util.concurrent.ScheduledFuture;
import java.util.concurrent.ScheduledThreadPoolExecutor;
import java.util.concurrent.TimeUnit;
import java.util.function.Consumer;
import java.util.function.DoubleSupplier;
import java.util.function.Function;
import loadline.internal.Agent;
import loadline.internal.Client;
import loadline.internal.Json;
import loadline.internal.RuntimeProbe;

/**
 * The SDK: connects to the loadline agent, tells it what this JVM is doing,
 * and holds each {@link Pool} to the limit the agent works out.
 *
 * <p>There is one instance per process, {@link #get()}. Without an agent it
 * does nothing and limits nothing, and if the agent goes away the limits go
 * with it: loadline is never the reason a service is down.
 *
 * <pre>{@code
 * Loadline loadline = Loadline.get().start();
 * Pool pool = loadline.pool("thumbnails");
 * pool.run(() -> render(image));
 * }</pre>
 */
public final class Loadline implements AutoCloseable {
  private static final long DEFAULT_REPORT_MS = 250;
  /** How long limits are kept after the agent goes away, ms. */
  private static final long DEFAULT_HOLD_MS = 5000;

  private static final System.Logger LOG = System.getLogger("loadline");
  private static final Loadline INSTANCE = new Loadline();

  /** The instance of this process. */
  public static Loadline get() {
    return INSTANCE;
  }

  private final LoadlineOptions options = new LoadlineOptions();
  private final Function<String, String> env;
  private final Map<String, Pool> pools = new ConcurrentHashMap<>();
  private final Map<String, DoubleSupplier> gauges = new ConcurrentHashMap<>();
  private final Map<String, DoubleSupplier> pressures = new ConcurrentHashMap<>();

  /** Guards what a connection coming and going changes, against the timers. */
  private final Object state = new Object();
  /** Counts connections and disconnections, so that late work can tell it is late. */
  private volatile int generation;
  private volatile boolean connected;
  private ScheduledFuture<?> reporting;
  private ScheduledFuture<?> holding;

  private boolean started;
  private volatile ScheduledThreadPoolExecutor scheduler;
  private volatile Client client;
  private volatile RuntimeProbe runtime;
  private volatile Agent agent;
  private volatile String socket;
  private volatile Set<String> proxied = Set.of();
  private volatile Map<String, Object> welcome;
  private volatile long reportMs = DEFAULT_REPORT_MS;
  private volatile boolean debug;
  private volatile int maxThreads;
  /** The connection on which `hello` was last said. Reporting thread only. */
  private int greeted = -1;

  /** An instance of its own, for tests and for programs that are two services in one. */
  public Loadline() {
    this(null);
  }

  public Loadline(LoadlineOptions options) {
    this(options, System::getenv);
  }

  Loadline(LoadlineOptions options, Function<String, String> env) {
    this.options.merge(options);
    this.env = env;
  }

  private static boolean yes(String value) {
    return value != null && value.trim().matches("(?i)1|true|yes");
  }

  private void log(String message) {
    if (debug) System.err.println("loadline: " + message);
    try {
      LOG.log(System.Logger.Level.DEBUG, message);
    } catch (RuntimeException ignored) {
      // A logging setup that fails is not the service's problem either.
    }
  }

  /**
   * Connects to the agent, starting one if there is none. Safe to call more
   * than once. Without an agent the SDK does nothing and limits nothing.
   */
  public Loadline start() {
    return start(null);
  }

  /** Like {@link #start()}, with options that add to those given earlier. */
  public synchronized Loadline start(LoadlineOptions options) {
    if (started) return this;
    this.options.merge(options);
    started = true;
    try {
      open();
    } catch (RuntimeException | LinkageError failed) {
      log("could not start: " + failed);
    }
    return this;
  }

  private void open() {
    debug = Boolean.TRUE.equals(options.debug) || yes(env.apply("LOADLINE_DEBUG"));
    if (yes(env.apply("LOADLINE_DISABLED"))) return;
    Path path = options.socket;
    if (path == null) {
      String given = env.apply("LOADLINE_SOCKET");
      if (given != null && !given.isEmpty()) path = Path.of(given);
    }
    if (path == null && !Boolean.FALSE.equals(options.spawn)) {
      agent = Agent.spawn(env, options.profile == null ? null : options.profile.wire(), options.name, this::log);
      if (agent != null) path = agent.socket();
    }
    if (path == null) return;
    socket = path.toString();
    maxThreads = options.maxThreads != null ? options.maxThreads : positive(env.apply("LOADLINE_MAX_THREADS"));
    if (!Boolean.FALSE.equals(options.runtime)) runtime = new RuntimeProbe();

    ScheduledThreadPoolExecutor timers =
        new ScheduledThreadPoolExecutor(
            1,
            task -> {
              Thread thread = new Thread(task, "loadline-report");
              thread.setDaemon(true);
              return thread;
            });
    timers.setRemoveOnCancelPolicy(true);
    scheduler = timers;
    client =
        new Client(
            path,
            new Client.Handlers() {
              @Override
              public void connect() {
                onConnect();
              }

              @Override
              public void disconnect() {
                onDisconnect();
              }

              @Override
              public void message(Map<String, Object> message) {
                onMessage(message);
              }
            });
    client.connect();
    schedule(options.reportInterval != null ? options.reportInterval.toMillis() : DEFAULT_REPORT_MS);
  }

  private static int positive(String text) {
    if (text == null) return 0;
    try {
      return Math.max(0, Integer.parseInt(text.trim()));
    } catch (NumberFormatException notANumber) {
      return 0;
    }
  }

  /** Disconnects and removes every limit. */
  public synchronized void stop() {
    ScheduledThreadPoolExecutor timers = scheduler;
    scheduler = null;
    synchronized (state) {
      generation++;
      connected = false;
      reporting = null;
      holding = null;
    }
    if (timers != null) timers.shutdownNow();
    Client connection = client;
    client = null;
    if (connection != null) connection.close();
    runtime = null;
    Agent own = agent;
    agent = null;
    if (own != null) own.stop();
    welcome = null;
    proxied = Set.of();
    started = false;
    for (Pool pool : pools.values()) pool.setLimit(null, "sdk");
  }

  /** The same as {@link #stop()}. */
  @Override
  public void close() {
    stop();
  }

  /** The profile in effect: the one asked for, the agent's, or {@link Profile#BALANCED}. */
  public Profile profile() {
    return profile(null);
  }

  /** The profile in effect, with {@code preferred} first in line if it is not {@code null}. */
  public Profile profile(Profile preferred) {
    if (preferred != null) return preferred;
    if (options.profile != null) return options.profile;
    Profile fromEnv = Profile.parse(env.apply("LOADLINE_PROFILE"));
    if (fromEnv != null) return fromEnv;
    Map<String, Object> welcome = this.welcome;
    Profile agents = welcome == null ? null : Profile.parse(String.valueOf(welcome.get("profile")));
    return agents != null ? agents : Profile.BALANCED;
  }

  /** The pool called {@code name}, created on first use. */
  public Pool pool(String name) {
    return pool(name, null);
  }

  /**
   * The pool called {@code name}, created with {@code options} on first use.
   * A name is 1 to 64 characters out of letters, digits and {@code -_.:/};
   * a pool with another name works, and is never limited.
   */
  public Pool pool(String name, PoolOptions options) {
    Objects.requireNonNull(name, "name");
    Pool existing = pools.get(name);
    if (existing != null) return existing;
    start();
    Pool pool = pools.computeIfAbsent(name, key -> new Pool(key, options));
    if (proxied.contains(name)) pool.setLimit(null, "proxy");
    soon(this::introduce);
    return pool;
  }

  /**
   * Publishes a number, such as a queue's depth, with loadline's metrics. It
   * does not influence any limit. {@code value} is called at every report,
   * four times a second, on loadline's own thread; pass {@code null} to stop.
   */
  public void gauge(String name, DoubleSupplier value) {
    Objects.requireNonNull(name, "name");
    if (value == null) gauges.remove(name);
    else gauges.put(name, value);
  }

  /** Publishes a number that does not change by itself. */
  public void gauge(String name, double value) {
    gauge(name, () -> value);
  }

  /**
   * Tells loadline about a constraint only the service knows, such as a
   * database connection pool: 1.0 means at its target, and above it loadline
   * backs off. {@code value} is called at every report, four times a second,
   * on loadline's own thread; pass {@code null} to stop.
   */
  public void pressure(String name, DoubleSupplier value) {
    Objects.requireNonNull(name, "name");
    if (value == null) pressures.remove(name);
    else pressures.put(name, value);
  }

  /** Reports a pressure that does not change by itself. */
  public void pressure(String name, double value) {
    pressure(name, () -> value);
  }

  /**
   * Makes the tasks of a thread pool a pool of loadline's: at most the limit
   * run at a time, and the rest wait their turn in the executor as they
   * always did. See {@link #executor(ExecutorService, String, PoolOptions)}.
   */
  public ExecutorService executor(ExecutorService delegate, String pool) {
    return executor(delegate, pool, null);
  }

  /**
   * Wraps {@code delegate} so that each task takes a slot of the pool called
   * {@code pool} for as long as it runs. A task that finds the pool full
   * waits on the thread that picked it up; nothing is rejected, and the
   * futures behave as before. Unless {@code options} say otherwise the pool
   * has the {@code throughput} profile.
   */
  public ExecutorService executor(ExecutorService delegate, String pool, PoolOptions options) {
    return new LimitedExecutor(delegate, pool(pool, options != null ? options : background()));
  }

  /** Wraps a message handler so that every call runs in a slot of the pool called {@code consumer}. */
  public <T> Consumer<T> consumer(Consumer<T> handler) {
    return consumer("consumer", null, handler);
  }

  /** Wraps a message handler so that every call runs in a slot of the pool called {@code pool}. */
  public <T> Consumer<T> consumer(String pool, Consumer<T> handler) {
    return consumer(pool, null, handler);
  }

  /**
   * Wraps a message handler so that every call runs in a slot of the pool
   * called {@code pool}: see {@link Pool#consumer}. Unless {@code options}
   * say otherwise the pool has the {@code throughput} profile.
   */
  public <T> Consumer<T> consumer(String pool, PoolOptions options, Consumer<T> handler) {
    return pool(pool, options != null ? options : background()).consumer(handler);
  }

  private static PoolOptions background() {
    return new PoolOptions().profile(Profile.THROUGHPUT);
  }

  /** What the agent said when the connection was made, or {@code null}. For tests. */
  Map<String, Object> welcome() {
    return welcome;
  }

  /** The agent this SDK started, or {@code null}. For tests. */
  Agent agent() {
    return agent;
  }

  /** The SDK's own view: connected or not, and the limit and the work in flight of each pool. */
  public Status status() {
    List<Status.PoolStatus> all = new ArrayList<>();
    for (Pool pool : pools.values()) all.add(new Status.PoolStatus(pool));
    Map<String, Object> welcome = this.welcome;
    return new Status(connected, socket, welcome != null && Boolean.TRUE.equals(welcome.get("observe_only")), all);
  }

  // -- protocol -----------------------------------------------------------------

  /** Runs `task` on the reporting thread, which is the only one that writes to the agent. */
  private void soon(Runnable task) {
    ScheduledThreadPoolExecutor timers = scheduler;
    if (timers == null) return;
    try {
      timers.execute(() -> quietly(task));
    } catch (RejectedExecutionException stopped) {
      // Stopped in the meantime.
    }
  }

  /** Nothing loadline does on its own threads may end them, or reach the service. */
  private static void quietly(Runnable task) {
    try {
      task.run();
    } catch (Throwable ignored) {
      // Swallowed on purpose.
    }
  }

  private void schedule(long ms) {
    long every = Math.min(5000, Math.max(50, ms));
    synchronized (state) {
      ScheduledThreadPoolExecutor timers = scheduler;
      if (timers == null) return;
      if (reporting != null) {
        if (every == reportMs) return;
        reporting.cancel(false);
      }
      reportMs = every;
      try {
        reporting = timers.scheduleAtFixedRate(() -> quietly(this::report), every, every, TimeUnit.MILLISECONDS);
      } catch (RejectedExecutionException stopped) {
        // Stopped in the meantime.
      }
    }
  }

  private void declare(Pool pool, Client connection, int generation) {
    Map<String, Object> message = new LinkedHashMap<>();
    message.put("t", "pool");
    message.put("name", pool.name());
    PoolOptions options = pool.options;
    if (options.profile != null) message.put("profile", options.profile.wire());
    if (options.priority != null) message.put("priority", options.priority.wire());
    if (options.max != null) message.put("max", options.max);
    if (options.min != null) message.put("min", options.min);
    // Remembered per connection: an agent that restarted has to be told again.
    if (connection.send(Json.write(message))) pool.declaredIn = generation;
  }

  /**
   * Says who this is and which pools it has, to an agent that has not heard
   * it on this connection. Runs on the reporting thread.
   */
  private void introduce() {
    Client connection = client;
    if (connection == null || !connected) return;
    int generation = this.generation;
    if (greeted != generation) {
      Map<String, Object> hello = new LinkedHashMap<>();
      hello.put("t", "hello");
      hello.put("pid", ProcessHandle.current().pid());
      hello.put("runtime", "java " + System.getProperty("java.version"));
      if (connection.send(Json.write(hello))) greeted = generation;
    }
    for (Pool pool : pools.values()) {
      if (pool.declaredIn != generation) declare(pool, connection, generation);
    }
  }

  private void onConnect() {
    synchronized (state) {
      generation++;
      connected = true;
      if (holding != null) holding.cancel(false);
      holding = null;
    }
    log("connected to " + socket);
    for (Pool pool : pools.values()) pool.enforcedBySdk();
    soon(this::introduce);
  }

  private void onDisconnect() {
    log("agent went away");
    // A limit is only as good as the agent adjusting it. An agent that
    // restarts is back within moments; one that stays away must not leave
    // the service throttled on a number nobody is watching.
    synchronized (state) {
      connected = false;
      int gone = ++generation;
      ScheduledThreadPoolExecutor timers = scheduler;
      if (timers == null) return;
      if (holding != null) holding.cancel(false);
      long holdMs = options.hold != null ? Math.max(0, options.hold.toMillis()) : DEFAULT_HOLD_MS;
      try {
        holding = timers.schedule(() -> quietly(() -> letGo(gone)), holdMs, TimeUnit.MILLISECONDS);
      } catch (RejectedExecutionException stopped) {
        // Stopped in the meantime, which removed the limits already.
      }
    }
  }

  private void letGo(int gone) {
    synchronized (state) {
      // Connected again since: the limits are the new connection's business.
      if (generation != gone) return;
      proxied = Set.of();
      for (Pool pool : pools.values()) pool.setLimit(null, "sdk");
    }
  }

  private void onMessage(Map<String, Object> message) {
    Object type = message.get("t");
    if ("welcome".equals(type)) {
      welcome = message;
      Set<String> names = new HashSet<>();
      if (message.get("proxied") instanceof List<?> list) {
        for (Object name : list) if (name instanceof String text) names.add(text);
      }
      proxied = Set.copyOf(names);
      for (String name : names) {
        Pool pool = pools.get(name);
        if (pool != null) pool.setLimit(null, "proxy");
      }
      if (options.reportInterval == null && message.get("report_ms") instanceof Double ms && Double.isFinite(ms)) {
        schedule(ms.longValue());
      }
    } else if ("limits".equals(type) && message.get("pools") instanceof Map<?, ?> limits) {
      for (Map.Entry<?, ?> entry : limits.entrySet()) {
        Pool pool = pools.get(String.valueOf(entry.getKey()));
        if (pool == null || !(entry.getValue() instanceof Map<?, ?> said)) continue;
        Integer limit = said.get("limit") instanceof Double number && Double.isFinite(number) ? (int) Math.floor(number) : null;
        pool.setLimit(limit, said.get("enforced_by") instanceof String by ? by : null);
      }
    } else if ("error".equals(type)) {
      // Something that was declared is refused, a pool name for one. Worth
      // knowing, and not worth more than a line.
      String refused = String.valueOf(message.get("message"));
      if (debug) System.err.println("loadline: the agent refused: " + refused);
      try {
        LOG.log(System.Logger.Level.WARNING, "the agent refused: {0}", refused);
      } catch (RuntimeException ignored) {
        // See log().
      }
    }
  }

  private void report() {
    Client connection = client;
    if (connection == null) return;
    if (!connected) {
      // Keep windows short so that the first report after a reconnect does
      // not carry minutes of history.
      for (Pool pool : pools.values()) pool.report();
      return;
    }
    introduce();
    int generation = this.generation;
    Map<String, Object> work = new LinkedHashMap<>();
    for (Pool pool : pools.values()) {
      // A pool is declared before the first report that mentions it, even
      // one that was created a moment ago.
      if (pool.declaredIn != generation) declare(pool, connection, generation);
      Pool.Report window = pool.report();
      if (pool.proxied()) continue;
      Map<String, Object> entry = new LinkedHashMap<>();
      entry.put("done", window.done);
      entry.put("blocked", window.blocked);
      entry.put("rejected", window.rejected);
      entry.put("inflight", window.inflight);
      entry.put("max_inflight", window.maxInflight);
      entry.put("avg_inflight", window.avgInflight);
      entry.put("lat", window.lat);
      work.put(pool.name(), entry);
    }
    Map<String, Object> message = new LinkedHashMap<>();
    message.put("t", "report");
    message.put("pools", work);
    RuntimeProbe probe = runtime;
    if (probe != null) message.put("runtime", probe.sample());
    Map<String, Object> numbers = evaluate(gauges);
    if (numbers != null) message.put("gauges", numbers);
    Map<String, Object> pressure = evaluate(pressures);
    int ceiling = maxThreads;
    if (ceiling > 0 && !pressures.containsKey("threads")) {
      // Threads are a cliff like memory: one too many and the JVM cannot
      // start the next. How close it is counts as pressure of its own.
      if (pressure == null) pressure = new LinkedHashMap<>();
      double live = ManagementFactory.getThreadMXBean().getThreadCount();
      pressure.put("threads", Math.round(live / ceiling * 1000) / 1000.0);
    }
    if (pressure != null) message.put("pressure", pressure);
    connection.send(Json.write(message));
  }

  private static Map<String, Object> evaluate(Map<String, DoubleSupplier> entries) {
    if (entries.isEmpty()) return null;
    Map<String, Object> out = new LinkedHashMap<>();
    for (Map.Entry<String, DoubleSupplier> entry : entries.entrySet()) {
      double value;
      try {
        value = entry.getValue().getAsDouble();
      } catch (Throwable failed) {
        continue;
      }
      if (Double.isFinite(value)) out.put(entry.getKey(), value);
    }
    return out;
  }
}
