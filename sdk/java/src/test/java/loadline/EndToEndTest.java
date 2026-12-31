package loadline;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.junit.jupiter.api.Assertions.fail;
import static org.junit.jupiter.api.Assumptions.assumeTrue;

import java.io.BufferedReader;
import java.io.IOException;
import java.io.InputStreamReader;
import java.net.ServerSocket;
import java.net.URI;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.time.Duration;
import java.util.ArrayList;
import java.util.HashSet;
import java.util.List;
import java.util.Map;
import java.util.OptionalInt;
import java.util.Set;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicInteger;
import loadline.internal.Json;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;

/**
 * Against the real agent. Skipped when the binary has not been built
 * ({@code mise run build}), unless {@code LOADLINE_E2E=required} says that
 * skipping would be a failure, as `mise run test:java` does. {@code
 * LOADLINE_BIN} points at a binary somewhere else.
 */
class EndToEndTest {
  private static final Path BINARY = binary();

  private final HttpClient http = HttpClient.newBuilder().version(HttpClient.Version.HTTP_1_1).build();
  private final List<Launched> launched = new ArrayList<>();
  private final List<AutoCloseable> open = new ArrayList<>();
  private Path dir;

  private static Path binary() {
    List<Path> candidates = new ArrayList<>();
    String given = System.getenv("LOADLINE_BIN");
    if (given != null && !given.isEmpty()) candidates.add(Path.of(given));
    Path root = Path.of(System.getProperty("loadline.repository", "../.."));
    candidates.add(root.resolve("target/release/loadline"));
    candidates.add(root.resolve("target/debug/loadline"));
    for (Path candidate : candidates) {
      if (Files.isExecutable(candidate)) return candidate.toAbsolutePath().normalize();
    }
    return null;
  }

  @BeforeEach
  void needsTheBinary() throws IOException {
    if (BINARY == null && "required".equals(System.getenv("LOADLINE_E2E"))) {
      fail("the loadline binary is not built (mise run build), and LOADLINE_E2E=required");
    }
    assumeTrue(BINARY != null, "loadline binary not built");
    dir = Files.createTempDirectory("ll-");
  }

  @AfterEach
  void stop() throws Exception {
    for (int i = open.size() - 1; i >= 0; i--) open.get(i).close();
    for (Launched process : launched) process.stop();
    if (dir != null) {
      try (var files = Files.walk(dir)) {
        files.sorted(java.util.Comparator.reverseOrder()).forEach(path -> path.toFile().delete());
      }
    }
  }

  /** A process started for the test, with everything it wrote. */
  private static final class Launched {
    final Process process;
    private final StringBuffer output = new StringBuffer();

    private final Thread reading;

    Launched(Process process) {
      this.process = process;
      reading =
          new Thread(
              () -> {
                try (BufferedReader reader =
                    new BufferedReader(new InputStreamReader(process.getInputStream(), StandardCharsets.UTF_8))) {
                  String line;
                  while ((line = reader.readLine()) != null) output.append(line).append('\n');
                } catch (IOException closed) {
                  // The process is gone.
                }
              });
      reading.setDaemon(true);
      reading.start();
    }

    String output() {
      return output.toString();
    }

    /** Everything it wrote, once it has exited and its last lines have been read. */
    String finalOutput() throws InterruptedException {
      reading.join(5000);
      return output.toString();
    }

    /**
     * Asks it to stop, as a supervisor would: with the signal alone. {@link
     * Process#destroy()} also closes this end of its output, and the agent,
     * which says what it is doing as it stops, would then be writing to a
     * closed pipe.
     */
    void terminate() {
      process.toHandle().destroy();
    }

    void stop() throws InterruptedException {
      terminate();
      if (!process.waitFor(10, TimeUnit.SECONDS)) process.destroyForcibly();
    }
  }

  private Launched launch(Map<String, String> environment, String... arguments) throws IOException {
    List<String> command = new ArrayList<>();
    command.add(BINARY.toString());
    command.addAll(List.of(arguments));
    ProcessBuilder builder = new ProcessBuilder(command).directory(dir.toFile()).redirectErrorStream(true);
    builder.environment().putAll(environment);
    Launched process = new Launched(builder.start());
    launched.add(process);
    return process;
  }

  /** A port nothing listens on right now. */
  private static int freePort() throws IOException {
    try (ServerSocket socket = new ServerSocket(0)) {
      return socket.getLocalPort();
    }
  }

  private HttpResponse<String> get(String url) throws Exception {
    return http.send(HttpRequest.newBuilder(URI.create(url)).timeout(Duration.ofSeconds(10)).build(), HttpResponse.BodyHandlers.ofString());
  }

  @SuppressWarnings("unchecked")
  private static Map<String, Object> object(Object value) {
    return (Map<String, Object>) value;
  }

  private static List<?> list(Object value) {
    return (List<?>) value;
  }

  private Map<String, Object> status(int admin) throws Exception {
    return object(Json.read(get("http://127.0.0.1:" + admin + "/status").body()));
  }

  /** The rows of the SDK table that `loadline status` prints, one for each connected JVM. */
  private List<String> sdkRows(int admin) throws Exception {
    Process status =
        new ProcessBuilder(BINARY.toString(), "status", "--admin", "127.0.0.1:" + admin).redirectErrorStream(true).start();
    String table = new String(status.getInputStream().readAllBytes(), StandardCharsets.UTF_8);
    assertTrue(status.waitFor(10, TimeUnit.SECONDS), "loadline status to finish");
    assertEquals(0, status.exitValue(), table);
    assertTrue(table.lines().anyMatch(line -> line.startsWith("SDK ") && line.contains("HEAP") && line.contains("GC")), table);
    return table.lines().filter(line -> line.startsWith("java ")).toList();
  }

  @Test
  void anAgentHandsTheSdkItsLimitAndTheLimitHolds() throws Exception {
    Path socket = dir.resolve("agent.sock");
    int admin = freePort();
    Launched agent =
        launch(
            Map.of(),
            "agent", "--socket", socket.toString(), "--admin", "127.0.0.1:" + admin, "--state-file", "off",
            "--initial-concurrency", "3", "--window", "50ms", "--name", "e2e");
    Loadline loadline = new Loadline(new LoadlineOptions().socket(socket).spawn(false).hold(Duration.ofMillis(200)), name -> null);
    open.add(loadline);
    Pool pool = loadline.pool("jobs", new PoolOptions().profile(Profile.THROUGHPUT));
    Await.until(() -> pool.limit().equals(OptionalInt.of(3)), 10_000, "limit from the agent\n" + agent.output());

    // Something has to have survived a collection for there to be a reading of it.
    System.gc();
    ExecutorService threads = Executors.newFixedThreadPool(12);
    AtomicInteger running = new AtomicInteger();
    AtomicInteger peak = new AtomicInteger();
    try {
      List<Future<?>> all = new ArrayList<>();
      for (int i = 0; i < 12; i++) {
        all.add(
            threads.submit(
                () -> {
                  pool.run(
                      () -> {
                        peak.accumulateAndGet(running.incrementAndGet(), Math::max);
                        Await.sleep(40);
                        running.decrementAndGet();
                      });
                  return null;
                }));
      }
      for (Future<?> one : all) one.get(10, TimeUnit.SECONDS);
    } finally {
      threads.shutdownNow();
    }
    assertEquals(3, peak.get());

    Map<String, Object> document =
        Await.until(
            () -> {
              Map<String, Object> now = status(admin);
              List<?> pools = list(now.get("pools"));
              List<?> clients = list(now.get("clients"));
              boolean counted = !pools.isEmpty() && Double.valueOf(12).equals(object(pools.get(0)).get("completed_total"));
              boolean read = !clients.isEmpty() && object(clients.get(0)).get("heap") instanceof Double heap && heap > 0;
              return counted && read ? now : null;
            },
            10_000,
            "work and readings to show up in the status\n" + agent.output());
    assertEquals("e2e", document.get("name"));
    Map<String, Object> jobs = object(list(document.get("pools")).get(0));
    assertEquals("jobs", jobs.get("name"));
    assertEquals("throughput", jobs.get("profile"));
    assertEquals("sdk", jobs.get("enforced_by"));
    assertEquals(1, list(document.get("clients")).size());
    Map<String, Object> client = object(list(document.get("clients")).get(0));
    assertEquals((double) ProcessHandle.current().pid(), client.get("pid"));
    assertTrue(String.valueOf(client.get("runtime")).startsWith("java "), String.valueOf(client.get("runtime")));
    assertEquals(List.of("jobs"), client.get("pools"));
    double heap = (double) client.get("heap");
    assertTrue(heap > 0 && heap < 1, "heap after collection, as a share of its limit: " + heap);
    assertTrue(client.get("gc") instanceof Double share && share >= 0 && share <= 1, "gc " + client.get("gc"));
    assertTrue(client.get("cpu") instanceof Double cores && cores >= 0, "cpu " + client.get("cpu"));

    // What a person sees: the JVM's row in the SDK table of `loadline status`.
    List<String> rows = sdkRows(admin);
    assertEquals(1, rows.size(), rows.toString());
    assertTrue(rows.get(0).matches("java \\S+\\s+" + ProcessHandle.current().pid() + "\\s+jobs\\s+.*\\d+%\\s+\\d+%.*"), rows.get(0));

    // The agent goes away: the limit is kept for a moment, then the SDK lets everything through.
    agent.stop();
    Await.until(() -> !loadline.status().connected(), 5000, "the SDK to notice");
    Await.until(() -> pool.limit().isEmpty(), 5000, "the limit to be dropped");
  }

  @Test
  void theSdkStartsAnAgentOfItsOwnWhenThereIsNone() throws Exception {
    // The agent inherits this JVM's environment, which the build gives
    // LOADLINE_ADMIN=off and LOADLINE_STATE_FILE=off (see pom.xml).
    assumeTrue("off".equals(System.getenv("LOADLINE_ADMIN")), "run through Maven, which sets the agent's environment");
    Loadline loadline =
        new Loadline(
            new LoadlineOptions().profile(Profile.LATENCY).name("e2e-own"),
            name -> name.equals("LOADLINE_BIN") ? BINARY.toString() : null);
    open.add(loadline);
    loadline.start();
    Await.until(() -> loadline.status().connected(), 10_000, "connection to the started agent");
    Await.until(() -> loadline.welcome() != null, 5000, "welcome");
    assertEquals("latency", loadline.welcome().get("profile"));
    Process agent = loadline.agent().process();
    Path socket = loadline.agent().socket();
    assertEquals(socket.toString(), loadline.status().socket());
    assertTrue(agent.isAlive());

    loadline.stop();
    assertTrue(agent.waitFor(10, TimeUnit.SECONDS), "the agent stops with the SDK");
    Await.until(() -> !Files.exists(socket), 5000, "the agent to remove its socket");
  }

  @Test
  void loadlineRunStartsASpringBootServiceProxiesToItAndShowsTheJvmsReadings() throws Exception {
    int port = freePort();
    int admin = freePort();
    Path socket = dir.resolve("l.sock");
    String java = Path.of(System.getProperty("java.home"), "bin", "java").toString();
    // Surefire may hide the class path of the tests behind a jar of its own.
    String classpath = System.getProperty("surefire.test.class.path", System.getProperty("java.class.path"));
    Launched run =
        launch(
            Map.of("CLASSPATH", classpath),
            "run", "--listen", "127.0.0.1:" + port, "--admin", "127.0.0.1:" + admin, "--workers", "2",
            "--state-file", "off", "--socket", socket.toString(), "--grace", "5s", "--name", "e2e-run", "--",
            java, "-Xmx256m", "-XX:TieredStopAtLevel=1", "loadline.fixtures.App",
            "--server.port={port}", "--server.address=127.0.0.1", "--spring.main.banner-mode=off", "--logging.level.root=WARN");

    String base = "http://127.0.0.1:" + port;
    Await.until(() -> get(base + "/__loadline/health").statusCode() == 200, 90_000, "workers to be ready\n" + run.output());
    Await.until(
        () -> list(status(admin).get("workers")).stream().filter(w -> "ready".equals(object(w).get("state"))).count() == 2,
        90_000,
        "both workers\n" + run.output());

    // At the same time, so that the proxy has reason to use both workers.
    List<CompletableFuture<HttpResponse<String>>> pending = new ArrayList<>();
    for (int i = 0; i < 20; i++) {
      HttpRequest request = HttpRequest.newBuilder(URI.create(base + "/item/" + i)).timeout(Duration.ofSeconds(30)).build();
      pending.add(http.sendAsync(request, HttpResponse.BodyHandlers.ofString()));
    }
    Set<Object> pids = new HashSet<>();
    Set<Object> workers = new HashSet<>();
    for (int i = 0; i < 20; i++) {
      HttpResponse<String> response = pending.get(i).get(30, TimeUnit.SECONDS);
      assertEquals(200, response.statusCode(), response.body());
      Map<String, Object> body = object(Json.read(response.body()));
      assertEquals("/item/" + i, body.get("url"));
      pids.add(body.get("pid"));
      workers.add(body.get("worker"));
    }
    assertEquals(2, pids.size(), "both workers served requests");
    assertEquals(Set.of("0", "1"), workers);

    Map<String, Object> document =
        Await.until(
            () -> {
              Map<String, Object> now = status(admin);
              List<?> clients = list(now.get("clients"));
              boolean reporting =
                  clients.size() == 2 && clients.stream().allMatch(c -> object(c).get("heap") instanceof Double heap && heap > 0);
              boolean counted = (double) object(list(now.get("pools")).get(0)).get("completed_total") >= 20;
              return reporting && counted ? now : null;
            },
            30_000,
            "SDKs to connect and report\n" + run.output());
    assertEquals("run", document.get("mode"));
    Map<String, Object> pool = object(list(document.get("pools")).get(0));
    assertEquals("http", pool.get("name"));
    assertEquals("proxy", pool.get("enforced_by"));
    Set<Object> reporting = new HashSet<>();
    for (Object each : list(document.get("clients"))) {
      Map<String, Object> client = object(each);
      // The SDK inside each worker reports the JVM's readings and leaves the
      // limiting of HTTP to the proxy.
      assertEquals(List.of(), client.get("pools"));
      assertTrue(String.valueOf(client.get("runtime")).startsWith("java "), String.valueOf(client.get("runtime")));
      assertTrue((double) client.get("heap") < 1);
      assertTrue(client.get("gc") instanceof Double);
      reporting.add(client.get("pid"));
    }
    assertEquals(pids, reporting, "the processes that report are the ones that serve");

    // `loadline status` prints the same document as a table: a row for each JVM.
    List<String> rows = sdkRows(admin);
    assertEquals(2, rows.size(), rows.toString());

    String metrics = get("http://127.0.0.1:" + admin + "/metrics").body();
    assertTrue(metrics.matches("(?s).*loadline_completed_total\\{pool=\"http\"} \\d+.*"), metrics);
    assertTrue(metrics.contains("loadline_workers 2"), metrics);

    run.terminate();
    assertTrue(run.process.waitFor(30, TimeUnit.SECONDS), "loadline stops its workers and exits");
    String output = run.finalOutput();
    assertEquals(0, run.process.exitValue(), output);
    assertTrue(output.contains("stopping"), output);
    assertFalse(Files.exists(socket), "socket removed on exit");
  }
}
