package loadline;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertTrue;

import jakarta.servlet.AsyncContext;
import jakarta.servlet.http.HttpServlet;
import jakarta.servlet.http.HttpServletRequest;
import jakarta.servlet.http.HttpServletResponse;
import java.io.IOException;
import java.io.InputStream;
import java.net.URI;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;
import java.nio.file.Files;
import java.nio.file.Path;
import java.time.Duration;
import java.util.ArrayList;
import java.util.List;
import java.util.Map;
import java.util.OptionalInt;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.CopyOnWriteArrayList;
import java.util.concurrent.TimeUnit;
import loadline.servlet.HttpOptions;
import loadline.servlet.LoadlineFilter;
import org.apache.catalina.Context;
import org.apache.catalina.Wrapper;
import org.apache.catalina.startup.Tomcat;
import org.apache.tomcat.util.descriptor.web.FilterDef;
import org.apache.tomcat.util.descriptor.web.FilterMap;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.Test;

/** The servlet filter in a real servlet container, with real requests. */
class FilterTest {
  private final Loadline loadline = new Loadline(new LoadlineOptions().spawn(false), name -> null);
  private final HttpClient http = HttpClient.newBuilder().version(HttpClient.Version.HTTP_1_1).build();
  private final List<AsyncContext> streams = new CopyOnWriteArrayList<>();
  private Tomcat tomcat;
  private int port;

  /** Answers after `ms`, at once or later, or opens an event stream. */
  private final class Work extends HttpServlet {
    private static final long serialVersionUID = 1L;

    @Override
    protected void service(HttpServletRequest request, HttpServletResponse response) throws IOException {
      String ms = request.getParameter("ms");
      long delay = ms == null ? 0 : Long.parseLong(ms);
      switch (String.valueOf(request.getPathInfo())) {
        case "/async":
          AsyncContext later = request.startAsync();
          later.setTimeout(20_000);
          Thread answering =
              new Thread(
                  () -> {
                    Await.sleep(delay);
                    try {
                      response.getWriter().write("later");
                    } catch (IOException gone) {
                      // The client went away.
                    }
                    later.complete();
                  });
          answering.setDaemon(true);
          answering.start();
          break;
        case "/sse":
          AsyncContext stream = request.startAsync();
          stream.setTimeout(0);
          response.setContentType("text/event-stream");
          response.getWriter().write("data: hello\n\n");
          response.flushBuffer();
          streams.add(stream);
          break;
        default:
          Await.sleep(delay);
          response.getWriter().write("ok");
      }
    }
  }

  private LoadlineFilter serve(HttpOptions options, Map<String, String> parameters) throws Exception {
    LoadlineFilter filter = new LoadlineFilter(loadline, options);
    Path base = Files.createTempDirectory("ll-tomcat");
    tomcat = new Tomcat();
    tomcat.setBaseDir(base.toString());
    tomcat.setPort(0);
    tomcat.getConnector().setProperty("address", "127.0.0.1");
    Context context = tomcat.addContext("/app", base.toString());
    FilterDef definition = new FilterDef();
    definition.setFilterName("loadline");
    definition.setFilter(filter);
    definition.setAsyncSupported("true");
    parameters.forEach(definition::addInitParameter);
    context.addFilterDef(definition);
    FilterMap mapping = new FilterMap();
    mapping.setFilterName("loadline");
    mapping.addURLPattern("/*");
    context.addFilterMap(mapping);
    Wrapper servlet = Tomcat.addServlet(context, "work", new Work());
    servlet.setAsyncSupported(true);
    servlet.addMapping("/*");
    tomcat.start();
    port = tomcat.getConnector().getLocalPort();
    return filter;
  }

  private LoadlineFilter serve(HttpOptions options) throws Exception {
    return serve(options, Map.of());
  }

  @AfterEach
  void stop() throws Exception {
    for (AsyncContext stream : streams) {
      try {
        stream.complete();
      } catch (RuntimeException over) {
        // Completed already.
      }
    }
    if (tomcat != null) {
      tomcat.stop();
      tomcat.destroy();
    }
    loadline.stop();
  }

  private HttpRequest request(String path, String... headers) {
    HttpRequest.Builder request =
        HttpRequest.newBuilder(URI.create("http://127.0.0.1:" + port + "/app" + path)).timeout(Duration.ofSeconds(30));
    for (int i = 0; i + 1 < headers.length; i += 2) request.header(headers[i], headers[i + 1]);
    return request.build();
  }

  private CompletableFuture<HttpResponse<String>> get(String path, String... headers) {
    return http.sendAsync(request(path, headers), HttpResponse.BodyHandlers.ofString());
  }

  private static HttpResponse<String> done(CompletableFuture<HttpResponse<String>> pending) throws Exception {
    return pending.get(30, TimeUnit.SECONDS);
  }

  @Test
  void turnsTheExcessAwayAndSaysSo() throws Exception {
    Pool pool = serve(new HttpOptions().queueTimeout(Duration.ZERO)).pool();
    assertEquals("http", pool.name());

    // No limit: everything is served.
    List<CompletableFuture<HttpResponse<String>>> open = new ArrayList<>();
    for (int i = 0; i < 6; i++) open.add(get("/slow?ms=50"));
    for (CompletableFuture<HttpResponse<String>> one : open) assertEquals(200, done(one).statusCode());
    assertEquals(6, pool.report().done);

    pool.setLimit(2, null);
    List<CompletableFuture<HttpResponse<String>>> burst = new ArrayList<>();
    for (int i = 0; i < 6; i++) burst.add(get("/slow?ms=400"));
    int served = 0;
    int shed = 0;
    for (CompletableFuture<HttpResponse<String>> one : burst) {
      HttpResponse<String> response = done(one);
      if (response.statusCode() == 200) {
        served++;
        assertEquals("ok", response.body());
        continue;
      }
      shed++;
      assertEquals(503, response.statusCode());
      assertEquals("1", response.headers().firstValue("retry-after").orElse(null));
      assertEquals("shed", response.headers().firstValue("x-loadline").orElse(null));
      assertTrue(response.headers().firstValue("content-type").orElse("").startsWith("text/plain"));
      assertEquals("overloaded, retry shortly\n", response.body());
    }
    assertEquals(2, served);
    assertEquals(4, shed);

    Pool.Report report = pool.report();
    assertEquals(2, report.done, "what was turned away is not work done");
    assertEquals(4, report.blocked);
    assertEquals(4, report.rejected);
    assertEquals(2, report.maxInflight);
    assertEquals(0, pool.inflight());
  }

  @Test
  void aShortWaitRidesOutABurst() throws Exception {
    Pool pool = serve(new HttpOptions().queueTimeout(Duration.ofSeconds(10))).pool();
    pool.setLimit(1, null);
    List<CompletableFuture<HttpResponse<String>>> burst = new ArrayList<>();
    for (int i = 0; i < 3; i++) burst.add(get("/slow?ms=60"));
    for (CompletableFuture<HttpResponse<String>> one : burst) assertEquals(200, done(one).statusCode());
    Pool.Report report = pool.report();
    assertEquals(3, report.done);
    assertEquals(2, report.blocked);
    assertEquals(0, report.rejected);
    assertEquals(1, report.maxInflight);
  }

  @Test
  void howLongARequestMayWaitFollowsTheProfile() throws Exception {
    // `latency`: a tenth of a second, then the answer is no.
    Pool pool = serve(new HttpOptions().profile(Profile.LATENCY)).pool();
    assertEquals(Profile.LATENCY, pool.options.profile);
    pool.setLimit(1, null);
    CompletableFuture<HttpResponse<String>> busy = get("/slow?ms=1500");
    Await.until(() -> pool.inflight() == 1, 5000, "the first request to be in flight");
    long start = System.nanoTime();
    assertEquals(503, done(get("/slow")).statusCode());
    long waited = (System.nanoTime() - start) / 1_000_000;
    assertTrue(waited >= 90 && waited < 1000, "waited " + waited + " ms");
    assertEquals(200, done(busy).statusCode());
  }

  @Test
  void automaticProbeDetectionIsTheDefault() throws Exception {
    Pool pool = serve(new HttpOptions().queueTimeout(Duration.ZERO)).pool();
    pool.setLimit(1, null);
    try (Permit held = pool.acquire()) {
      assertEquals(503, done(get("/other")).statusCode());
      assertEquals(200, done(get("/other", "User-Agent", "kube-probe/1.33")).statusCode());
    }
  }

  @Test
  void healthChecksGetThroughWhenTheServerIsFull() throws Exception {
    HttpOptions options =
        new HttpOptions()
            .queueTimeout(Duration.ZERO)
            .healthPaths(List.of("/health"))
            .priority(request -> "1".equals(request.getHeader("x-vip")) ? Priority.CRITICAL : null);
    Pool pool = serve(options).pool();
    pool.setLimit(1, null);
    CompletableFuture<HttpResponse<String>> busy = get("/slow?ms=2000");
    Await.until(() -> pool.inflight() == 1, 5000, "the slow request to be in flight");

    assertEquals(503, done(get("/other")).statusCode());
    assertEquals(503, done(get("/other", "User-Agent", "kube-probe/1.33")).statusCode());
    assertEquals(503, done(get("/other", "User-Agent", "ELB-HealthChecker/2.0")).statusCode());
    assertEquals(200, done(get("/health")).statusCode(), "a health path, given without the context path");
    assertEquals(200, done(get("/health?verbose=1")).statusCode());
    assertEquals(503, done(get("/healthy")).statusCode());
    assertEquals(200, done(get("/other", "x-vip", "1")).statusCode(), "the service's own idea of what matters");
    assertEquals(200, done(busy).statusCode());
  }

  @Test
  void anAnswerGivenLaterHoldsItsSlotUntilItIsGiven() throws Exception {
    Pool pool = serve(new HttpOptions().queueTimeout(Duration.ZERO)).pool();
    pool.setLimit(1, null);
    CompletableFuture<HttpResponse<String>> later = get("/async?ms=600");
    Await.until(() -> pool.inflight() == 1, 5000, "the request to be in flight");
    // The container's thread is long back in its pool. The work is not done.
    Await.sleep(200);
    assertEquals(1, pool.inflight());
    assertEquals(503, done(get("/slow")).statusCode());

    HttpResponse<String> answer = done(later);
    assertEquals(200, answer.statusCode());
    assertEquals("later", answer.body());
    Await.until(() -> pool.inflight() == 0, 5000, "the slot to come back");
    Pool.Report report = pool.report();
    assertEquals(1, report.done);
    assertTrue(report.lat[0] >= 550, "the whole of it is the work's duration: " + report.lat[0]);
    assertEquals(200, done(get("/slow")).statusCode());
  }

  @Test
  void anEventStreamGivesItsSlotBackOnceItHasStarted() throws Exception {
    Pool pool = serve(new HttpOptions().queueTimeout(Duration.ZERO)).pool();
    pool.setLimit(1, null);
    HttpResponse<InputStream> stream = http.send(request("/sse"), HttpResponse.BodyHandlers.ofInputStream());
    try (InputStream body = stream.body()) {
      assertEquals(200, stream.statusCode());
      assertTrue(stream.headers().firstValue("content-type").orElse("").startsWith("text/event-stream"));
      assertEquals('d', body.read());
      Await.until(() -> pool.inflight() == 0, 5000, "the stream's slot to come back");
      // The stream is still open, and the server has room.
      assertEquals(200, done(get("/slow?ms=20")).statusCode());
      assertEquals(2, pool.report().done);
    }
  }

  @Test
  void leavesRequestsAloneWhenALoadlineProxyInFrontAlreadyLimitsThem() throws Exception {
    Pool pool = serve(new HttpOptions().queueTimeout(Duration.ZERO)).pool();
    pool.setLimit(1, "proxy");
    assertEquals(OptionalInt.empty(), pool.limit());
    List<CompletableFuture<HttpResponse<String>>> burst = new ArrayList<>();
    for (int i = 0; i < 4; i++) burst.add(get("/slow?ms=200"));
    for (CompletableFuture<HttpResponse<String>> one : burst) assertEquals(200, done(one).statusCode());
    Pool.Report report = pool.report();
    assertEquals(0, report.done, "the proxy counts that work itself");
    assertEquals(0, report.maxInflight);
  }

  @Test
  void aFaultInTheInstrumentationNeverReachesTheService() throws Exception {
    HttpOptions options =
        new HttpOptions()
            .queueTimeout(Duration.ZERO)
            .priority(
                request -> {
                  throw new IllegalStateException("a bug in the service's own callback");
                });
    Pool pool = serve(options).pool();
    pool.setLimit(1, null);
    assertEquals(200, done(get("/slow")).statusCode());
    assertEquals(200, done(get("/slow")).statusCode());
    assertEquals(0, pool.inflight());
  }

  @Test
  void aContainerThatIsNotSpringConfiguresItWhereItDeclaresIt() throws Exception {
    Map<String, String> parameters =
        Map.of(
            "pool", "web",
            "profile", "throughput",
            "queue-timeout-ms", "0",
            "shed-status", "429",
            "health-paths", "/health, /ready",
            "max", "40",
            "min", "2");
    Pool pool = serve(new HttpOptions(), parameters).pool();
    assertEquals("web", pool.name());
    assertEquals(Profile.THROUGHPUT, pool.options.profile);
    assertEquals(40, pool.options.max);
    assertEquals(2, pool.options.min);
    pool.setLimit(1, null);
    CompletableFuture<HttpResponse<String>> busy = get("/slow?ms=1000");
    Await.until(() -> pool.inflight() == 1, 5000, "the slow request to be in flight");
    assertEquals(429, done(get("/slow")).statusCode());
    assertEquals(200, done(get("/ready")).statusCode());
    assertEquals(200, done(busy).statusCode());
  }
}
