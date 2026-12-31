package loadline;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.lang.management.ManagementFactory;
import java.time.Duration;
import java.util.ArrayList;
import java.util.List;
import java.util.Map;
import java.util.OptionalInt;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.Test;

/** The SDK against a stand-in for the agent: what it sends, and what it does with what it is sent. */
class LoadlineTest {
  private final List<AutoCloseable> open = new ArrayList<>();

  @AfterEach
  void close() throws Exception {
    for (int i = open.size() - 1; i >= 0; i--) open.get(i).close();
  }

  private FakeAgent agent(String welcome) throws Exception {
    FakeAgent agent = new FakeAgent(welcome).listen();
    open.add(agent);
    return agent;
  }

  private static LoadlineOptions options(FakeAgent agent) {
    return new LoadlineOptions()
        .socket(agent.socket)
        .spawn(false)
        .reportInterval(Duration.ofMillis(20))
        .hold(Duration.ofMillis(100));
  }

  private Loadline sdk(LoadlineOptions options) {
    Loadline loadline = new Loadline(options, name -> null);
    open.add(loadline);
    return loadline;
  }

  @SuppressWarnings("unchecked")
  private static Map<String, Object> object(Object value) {
    return (Map<String, Object>) value;
  }

  @Test
  void introducesItselfDeclaresItsPoolsAndAppliesTheLimitsItIsSent() throws Exception {
    FakeAgent agent = agent(FakeAgent.welcome());
    Loadline loadline = sdk(options(agent));
    Pool pool = loadline.pool("orders", new PoolOptions().profile(Profile.THROUGHPUT).max(50));
    Await.until(() -> agent.of("pool").size() == 1, 2000, "pool declaration");

    Map<String, Object> hello = agent.of("hello").get(0);
    assertEquals((double) ProcessHandle.current().pid(), hello.get("pid"));
    assertTrue(String.valueOf(hello.get("runtime")).matches("java \\d+.*"), String.valueOf(hello.get("runtime")));
    assertEquals(Map.of("t", "pool", "name", "orders", "profile", "throughput", "max", 50.0), agent.of("pool").get(0));
    Await.until(() -> loadline.profile() == Profile.LATENCY, 2000, "the agent's profile");
    assertTrue(loadline.status().connected());
    assertFalse(loadline.status().observeOnly());

    assertEquals(OptionalInt.empty(), pool.limit());
    agent.sendRaw("{\"t\":\"limits\",\"pools\":{\"orders\":{\"limit\":3},\"unknown\":{\"limit\":1}}}");
    Await.until(() -> pool.limit().equals(OptionalInt.of(3)), 2000, "limit");
    agent.limit("orders", null);
    Await.until(() -> pool.limit().isEmpty(), 2000, "limit removed");

    Status.PoolStatus status = loadline.status().pools().get(0);
    assertEquals("orders", status.name());
    assertEquals(OptionalInt.empty(), status.limit());
    assertEquals(0, status.inflight());
    assertEquals(0, status.waiting());
    assertEquals("sdk", status.enforcedBy());

    // The same pool again is the same pool, and is not declared again.
    assertTrue(pool == loadline.pool("orders"));
    // A pool that comes later is declared when it comes.
    loadline.pool("emails", new PoolOptions().priority(Priority.LOW).min(2));
    Await.until(() -> agent.of("pool").size() == 2, 2000, "second pool declaration");
    assertEquals(Map.of("t", "pool", "name", "emails", "priority", "low", "min", 2.0), agent.of("pool").get(1));
  }

  @Test
  void reportsWorkTheJvmsReadingsGaugesAndCustomPressure() throws Exception {
    FakeAgent agent = agent(null);
    Loadline loadline = sdk(options(agent));
    Pool pool = loadline.pool("orders");
    loadline.gauge("queue.depth", () -> 42);
    loadline.gauge(
        "broken",
        () -> {
          throw new IllegalStateException("no");
        });
    loadline.pressure("db.pool", 0.5);
    // Something has to have survived a collection for there to be a reading of it.
    System.gc();
    pool.run(() -> Await.sleep(5));

    Map<String, Object> report =
        Await.until(
            () ->
                agent.of("report").stream()
                    .filter(r -> object(r.get("pools")).get("orders") != null)
                    .filter(r -> Double.valueOf(1).equals(object(object(r.get("pools")).get("orders")).get("done")))
                    .filter(r -> (double) object(r.get("runtime")).get("heap_used") > 0)
                    .findFirst()
                    .orElse(null),
            5000,
            "a report of the work");
    Map<String, Object> orders = object(object(report.get("pools")).get("orders"));
    assertEquals(List.of("done", "blocked", "rejected", "inflight", "max_inflight", "avg_inflight", "lat"), List.copyOf(orders.keySet()));
    List<?> lat = (List<?>) orders.get("lat");
    assertEquals(1, lat.size());
    assertTrue((double) lat.get(0) >= 4, "milliseconds: " + lat.get(0));
    assertEquals(Map.of("queue.depth", 42.0), report.get("gauges"));
    assertEquals(Map.of("db.pool", 0.5), report.get("pressure"));

    Map<String, Object> runtime = object(report.get("runtime"));
    double used = (double) runtime.get("heap_used");
    double limit = (double) runtime.get("heap_limit");
    assertTrue(used > 0 && used < limit, "heap " + used + " of " + limit);
    assertEquals((double) ManagementFactory.getMemoryMXBean().getHeapMemoryUsage().getMax(), limit);
    double gc = (double) runtime.get("gc");
    assertTrue(gc >= 0 && gc <= 1, "gc " + gc);
    assertTrue((double) runtime.get("threads") >= 3, "threads " + runtime.get("threads"));
    assertTrue((double) runtime.get("cpu") >= 0, "cpu " + runtime.get("cpu"));
    if (System.getProperty("os.name").toLowerCase().contains("linux")) {
      assertTrue((double) runtime.get("rss") > 1 << 20, "rss " + runtime.get("rss"));
    }
    // A JVM has no event loop, and says nothing about one.
    assertNull(runtime.get("eld_p99_ms"));

    // A report goes out every interval, whether or not anything happened.
    int so = agent.of("report").size();
    Await.until(() -> agent.of("report").size() >= so + 3, 2000, "more reports");
    Map<String, Object> idle = object(object(agent.of("report").get(agent.of("report").size() - 1).get("pools")).get("orders"));
    assertEquals(0.0, idle.get("done"));
  }

  @Test
  void theThreadCountBecomesPressureOnceItHasACeiling() throws Exception {
    FakeAgent agent = agent(null);
    int live = Thread.activeCount();
    Loadline loadline = sdk(options(agent).maxThreads(1000));
    loadline.start();
    Map<String, Object> report = Await.until(() -> agent.of("report").stream().findFirst().orElse(null), 2000, "a report");
    double pressure = (double) object(report.get("pressure")).get("threads");
    assertTrue(pressure >= live / 1000.0 / 2 && pressure < 1, "threads over their ceiling: " + pressure);

    // The service's own idea of the same signal wins.
    loadline.pressure("threads", 0.25);
    Await.until(
        () -> Double.valueOf(0.25).equals(object(agent.of("report").get(agent.of("report").size() - 1).get("pressure")).get("threads")),
        2000,
        "the service's reading");
  }

  @Test
  void doesNotLimitWorkThatTheProxyInFrontAlreadyLimits() throws Exception {
    FakeAgent agent = agent(FakeAgent.welcome("http"));
    Loadline loadline = sdk(options(agent));
    Pool early = loadline.pool("http");
    Await.until(() -> early.enforcedBy().equals("proxy"), 2000, "proxied pool");
    agent.limit("http", 1);
    Await.sleep(50);
    assertEquals(OptionalInt.empty(), early.limit());
    early.acquire(Duration.ZERO).close();
    early.acquire(Duration.ZERO);
    early.acquire(Duration.ZERO);

    // Nothing is reported for it either: the proxy counts that work itself.
    int so = agent.of("report").size();
    Await.until(() -> agent.of("report").size() > so, 2000, "report");
    assertEquals(Map.of(), agent.of("report").get(agent.of("report").size() - 1).get("pools"));

    // What the agent says about one pool when it is declared holds for that pool only.
    Pool jobs = loadline.pool("jobs");
    agent.sendRaw("{\"t\":\"limits\",\"pools\":{\"jobs\":{\"limit\":2},\"late\":{\"limit\":null,\"enforced_by\":\"proxy\"}}}");
    Await.until(() -> jobs.limit().equals(OptionalInt.of(2)), 2000, "limit");
    assertEquals("sdk", jobs.enforcedBy());
  }

  @Test
  void keepsLimitsThroughAShortAbsenceOfTheAgentDropsThemAfterALongOneAndComesBack() throws Exception {
    FakeAgent agent = agent(null);
    Loadline loadline = sdk(options(agent).hold(Duration.ofMillis(1000)));
    Pool pool = loadline.pool("orders");
    Await.until(() -> agent.of("pool").size() == 1, 2000, "pool declaration");
    agent.limit("orders", 2);
    Await.until(() -> pool.limit().equals(OptionalInt.of(2)), 2000, "limit");

    // The agent restarts: back before the hold runs out, and the limit never went.
    agent.stop();
    Await.until(() -> !loadline.status().connected(), 2000, "the SDK to notice");
    assertEquals(OptionalInt.of(2), pool.limit());
    agent.listen();
    Await.until(() -> loadline.status().connected(), 3000, "reconnection");
    Await.until(() -> agent.of("pool").size() == 2, 2000, "the pool to be declared to the new agent");
    Await.sleep(1200);
    assertEquals(OptionalInt.of(2), pool.limit(), "a reconnection cancels the countdown");

    // The agent goes away for good: the limit is dropped, and work flows.
    agent.stop();
    Await.until(() -> !loadline.status().connected(), 2000, "the SDK to notice");
    assertEquals(OptionalInt.of(2), pool.limit(), "kept at first: the agent may only be restarting");
    Await.until(() -> pool.limit().isEmpty(), 5000, "the limit to be dropped");
    for (int i = 0; i < 10; i++) pool.acquire(Duration.ZERO);

    // And when it comes back, so do limits.
    agent.listen();
    Await.until(() -> agent.of("pool").size() == 3, 5000, "the pool to be declared again");
    agent.limit("orders", 20);
    Await.until(() -> pool.limit().equals(OptionalInt.of(20)), 2000, "limit");
  }

  @Test
  void aReportAfterAnAbsenceCoversTheLastIntervalNotTheWholeAbsence() throws Exception {
    FakeAgent agent = agent(null);
    Loadline loadline = sdk(options(agent));
    Pool pool = loadline.pool("orders");
    Await.until(() -> agent.of("pool").size() == 1, 2000, "pool declaration");
    agent.stop();
    Await.until(() -> !loadline.status().connected(), 2000, "the SDK to notice");
    for (int i = 0; i < 50; i++) pool.acquire().close();
    Await.sleep(100);
    agent.received.clear();
    agent.listen();
    Await.until(() -> agent.of("report").size() >= 2, 5000, "reports to the new agent");
    for (Map<String, Object> report : agent.of("report")) {
      assertEquals(0.0, object(object(report.get("pools")).get("orders")).get("done"));
    }
    // Every report on this connection came after the declaration.
    assertEquals("hello", agent.received.get(0).get("t"));
    assertEquals("pool", agent.received.get(1).get("t"));
  }

  @Test
  void ignoresWhatItDoesNotUnderstand() throws Exception {
    FakeAgent agent = agent(null);
    Loadline loadline = sdk(options(agent));
    Pool pool = loadline.pool("orders");
    Await.until(() -> agent.of("pool").size() == 1, 2000, "pool declaration");
    agent.sendRaw("not json");
    agent.sendRaw("[1,2,3]");
    agent.sendRaw("{\"t\":\"something-new\",\"pools\":7}");
    agent.sendRaw("{\"t\":\"limits\",\"pools\":\"nonsense\"}");
    agent.sendRaw("{\"t\":\"limits\",\"pools\":{\"orders\":7}}");
    agent.sendRaw("{\"t\":\"limits\",\"pools\":{\"orders\":{\"limit\":\"many\"}}}");
    agent.sendRaw("{\"t\":\"error\",\"message\":\"told off\"}");
    agent.sendRaw("x".repeat((1 << 20) + 4096));
    agent.sendRaw("{\"t\":\"limits\",\"future\":true,\"pools\":{\"orders\":{\"limit\":4.9,\"new_field\":[1]}}}");
    Await.until(() -> pool.limit().equals(OptionalInt.of(4)), 5000, "the limit that followed the noise");
    agent.sendRaw("{\"t\":\"limits\",\"pools\":{\"orders\":{\"limit\":0}}}");
    Await.until(() -> pool.limit().equals(OptionalInt.of(1)), 2000, "a limit is at least one");
    assertTrue(loadline.status().connected());
  }

  @Test
  void doesNothingWithoutAnAgentAndNothingWhenDisabled() throws Exception {
    // No socket, and it may not start an agent: nothing to talk to.
    Loadline alone = sdk(new LoadlineOptions().spawn(false));
    Pool pool = alone.pool("orders");
    for (int i = 0; i < 100; i++) pool.acquire(Duration.ZERO);
    assertFalse(alone.status().connected());
    assertNull(alone.status().socket());

    // No binary to start one from either.
    Loadline nothingToStart = new Loadline(new LoadlineOptions(), name -> name.equals("PATH") ? "/nonexistent" : null);
    open.add(nothingToStart);
    nothingToStart.start();
    assertNull(nothingToStart.status().socket());

    // A socket nobody listens on: it keeps trying, quietly.
    FakeAgent absent = new FakeAgent();
    open.add(absent);
    Loadline waiting = sdk(options(absent));
    waiting.pool("orders").acquire(Duration.ZERO).close();
    Await.sleep(150);
    assertFalse(waiting.status().connected());
    absent.listen();
    Await.until(() -> waiting.status().connected(), 5000, "connection once the agent is there");

    // Disabled: it does not even try.
    FakeAgent agent = agent(null);
    Loadline disabled = new Loadline(options(agent), name -> name.equals("LOADLINE_DISABLED") ? "1" : null);
    open.add(disabled);
    disabled.pool("orders").acquire(Duration.ZERO).close();
    Await.sleep(100);
    assertEquals(0, agent.connections());
    assertFalse(disabled.status().connected());
  }

  @Test
  void findsTheAgentThroughTheEnvironment() throws Exception {
    FakeAgent agent = agent(FakeAgent.welcome());
    Loadline loadline =
        new Loadline(
            new LoadlineOptions().spawn(false),
            name -> Map.of("LOADLINE_SOCKET", agent.socket.toString(), "LOADLINE_PROFILE", "throughput").get(name));
    open.add(loadline);
    loadline.start();
    Await.until(() -> loadline.status().connected(), 2000, "connection");
    assertEquals(agent.socket.toString(), loadline.status().socket());
    // The report interval is the agent's to say: 20 ms here, not the default 250.
    Await.until(() -> agent.of("report").size() >= 6, 1000, "reports at the agent's interval");
    assertEquals(Profile.THROUGHPUT, loadline.profile(), "the environment before the agent");
    assertEquals(Profile.LATENCY, loadline.profile(Profile.LATENCY), "and what is asked for before both");
  }

  @Test
  void stoppingRemovesEveryLimitAndItCanStartAgain() throws Exception {
    FakeAgent agent = agent(null);
    Loadline loadline = sdk(options(agent));
    Pool pool = loadline.pool("orders");
    Await.until(() -> agent.of("pool").size() == 1, 2000, "pool declaration");
    agent.limit("orders", 1);
    Await.until(() -> pool.limit().equals(OptionalInt.of(1)), 2000, "limit");
    loadline.stop();
    assertEquals(OptionalInt.empty(), pool.limit());
    assertFalse(loadline.status().connected());
    Await.until(() -> agent.connections() == 0, 2000, "the connection to close");

    loadline.start();
    Await.until(() -> agent.of("pool").size() == 2, 2000, "pool declared again");
    assertTrue(pool == loadline.pool("orders"));
  }
}
