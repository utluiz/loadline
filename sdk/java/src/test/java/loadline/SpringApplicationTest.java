package loadline;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertSame;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.net.URI;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;
import java.time.Duration;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.OptionalInt;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.TimeUnit;
import loadline.fixtures.App;
import loadline.servlet.LoadlineFilter;
import loadline.spring.LoadlineProperties;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.Test;
import org.springframework.boot.WebApplicationType;
import org.springframework.boot.builder.SpringApplicationBuilder;
import org.springframework.context.ConfigurableApplicationContext;
import org.springframework.core.Ordered;
import org.springframework.core.env.StandardEnvironment;
import org.springframework.core.env.SystemEnvironmentPropertySource;

/**
 * A Spring Boot application that has the SDK on its class path and no line
 * of code about it, started for real: embedded server, real requests.
 */
class SpringApplicationTest {
  private final HttpClient http = HttpClient.newBuilder().version(HttpClient.Version.HTTP_1_1).build();
  private ConfigurableApplicationContext context;
  private FakeAgent agent;
  private int port;

  @AfterEach
  void stop() throws Exception {
    if (context != null) context.close();
    if (agent != null) agent.close();
  }

  private ConfigurableApplicationContext run(WebApplicationType web, Map<String, Object> environment, String... properties) {
    if (context != null) context.close();
    List<String> arguments =
        new ArrayList<>(
            List.of(
                "--server.port=0",
                "--server.address=127.0.0.1",
                "--spring.main.banner-mode=off",
                "--logging.level.root=WARN",
                "--loadline.spawn=false",
                // The instance of the process outlives each application here.
                "--loadline.socket=" + (agent == null ? "/nonexistent/loadline.sock" : agent.socket)));
    for (String property : properties) arguments.add("--" + property);
    SpringApplicationBuilder application = new SpringApplicationBuilder(App.class).web(web);
    if (environment != null) {
      // What the operating system's environment looks like to Spring.
      StandardEnvironment given = new StandardEnvironment();
      Map<String, Object> variables = new HashMap<>(given.getSystemEnvironment());
      variables.putAll(environment);
      given.getPropertySources().replace("systemEnvironment", new SystemEnvironmentPropertySource("systemEnvironment", variables));
      application.environment(given);
    }
    context = application.run(arguments.toArray(String[]::new));
    if (web == WebApplicationType.SERVLET) {
      port = context.getEnvironment().getRequiredProperty("local.server.port", Integer.class);
    }
    return context;
  }

  private CompletableFuture<HttpResponse<String>> get(String path, String... headers) {
    HttpRequest.Builder request =
        HttpRequest.newBuilder(URI.create("http://127.0.0.1:" + port + path)).timeout(Duration.ofSeconds(30));
    for (int i = 0; i + 1 < headers.length; i += 2) request.header(headers[i], headers[i + 1]);
    return http.sendAsync(request.build(), HttpResponse.BodyHandlers.ofString());
  }

  private static int status(CompletableFuture<HttpResponse<String>> pending) throws Exception {
    return pending.get(30, TimeUnit.SECONDS).statusCode();
  }

  @SuppressWarnings("unchecked")
  private static Map<String, Object> object(Object value) {
    return (Map<String, Object>) value;
  }

  private Map<String, Object> lastReport() {
    List<Map<String, Object>> reports = agent.of("report");
    return reports.get(reports.size() - 1);
  }

  @Test
  void itsHttpRequestsAreLimitedWithNoCodeChanges() throws Exception {
    agent = new FakeAgent(FakeAgent.welcome()).listen();
    run(WebApplicationType.SERVLET, null, "loadline.http.queue-timeout=0ms", "loadline.http.health-paths=/item/health");

    Loadline loadline = context.getBean(Loadline.class);
    assertSame(Loadline.get(), loadline, "the instance the application's own code would use");
    LoadlineFilter filter = context.getBean(LoadlineFilter.class);
    assertEquals(Ordered.HIGHEST_PRECEDENCE + 10, ((Ordered) filter).getOrder(), "ahead of the filters that do work");

    Await.until(() -> agent.of("pool").size() == 1, 5000, "the http pool to be declared");
    assertEquals(Map.of("t", "pool", "name", "http"), agent.of("pool").get(0));
    assertTrue(String.valueOf(agent.of("hello").get(0).get("runtime")).startsWith("java "));

    // No limit yet: the application behaves as if loadline were not there.
    assertEquals(200, status(get("/work?ms=10")));

    Pool pool = filter.pool();
    agent.limit("http", 1);
    Await.until(() -> pool.limit().equals(OptionalInt.of(1)), 5000, "the limit from the agent");
    CompletableFuture<HttpResponse<String>> busy = get("/work?ms=1500");
    Await.until(() -> pool.inflight() == 1, 5000, "the slow request to be in flight");
    HttpResponse<String> turnedAway = get("/work").get(30, TimeUnit.SECONDS);
    assertEquals(503, turnedAway.statusCode());
    assertEquals("shed", turnedAway.headers().firstValue("x-loadline").orElse(null));
    assertEquals("1", turnedAway.headers().firstValue("retry-after").orElse(null));
    assertEquals(200, status(get("/item/health")), "a health path from the properties");
    assertEquals(503, status(get("/work", "User-Agent", "kube-probe/1.33")), "explicit paths replace probe detection");
    assertEquals(200, status(busy));

    // What the agent hears of it, the JVM's readings included.
    Map<String, Object> report =
        Await.until(
            () ->
                agent.of("report").stream()
                    .filter(r -> object(r.get("pools")).get("http") != null)
                    .filter(r -> (double) object(object(r.get("pools")).get("http")).get("rejected") > 0)
                    .findFirst()
                    .orElse(null),
            5000,
            "a report of the request that was turned away");
    double rejected =
        agent.of("report").stream()
            .filter(r -> object(r.get("pools")).get("http") != null)
            .mapToDouble(r -> (double) object(object(r.get("pools")).get("http")).get("rejected"))
            .sum();
    assertEquals(2.0, rejected, "both rejections count, even if split across windows");
    Map<String, Object> runtime = object(report.get("runtime"));
    assertTrue((double) runtime.get("heap_limit") > 0);
    assertTrue((double) runtime.get("threads") > 10, "a servlet container has a thread or two");
    assertTrue(runtime.containsKey("gc"));

    // Stopping the application lets go of the agent.
    context.close();
    Await.until(() -> agent.connections() == 0, 5000, "the connection to close");
    assertFalse(Loadline.get().status().connected());
  }

  @Test
  void behindTheLoadlineProxyHttpIsNotLimitedASecondTime() throws Exception {
    agent = new FakeAgent(FakeAgent.welcome("http")).listen();
    run(WebApplicationType.SERVLET, null, "loadline.http.queue-timeout=0ms");
    Pool pool = context.getBean(LoadlineFilter.class).pool();
    Await.until(() -> pool.enforcedBy().equals("proxy"), 5000, "the agent to say that its proxy limits http");
    agent.limit("http", 1);
    Await.sleep(100);

    List<CompletableFuture<HttpResponse<String>>> burst = new ArrayList<>();
    for (int i = 0; i < 4; i++) burst.add(get("/work?ms=300"));
    for (CompletableFuture<HttpResponse<String>> one : burst) assertEquals(200, status(one));

    // It still reports the JVM's readings, and nothing about the requests.
    int so = agent.of("report").size();
    Await.until(() -> agent.of("report").size() > so, 5000, "a report");
    assertEquals(Map.of(), lastReport().get("pools"));
    assertTrue(object(lastReport().get("runtime")).containsKey("heap_limit"));
  }

  @Test
  void theFilterAndTheWholeOfItCanBeSwitchedOff() throws Exception {
    agent = new FakeAgent(FakeAgent.welcome()).listen();

    run(WebApplicationType.SERVLET, null, "loadline.http.enabled=false");
    assertEquals(0, context.getBeanNamesForType(LoadlineFilter.class).length);
    assertEquals(1, context.getBeanNamesForType(Loadline.class).length);
    Await.until(() -> agent.of("hello").size() == 1, 5000, "the application to connect all the same");
    assertEquals(200, status(get("/work")));

    // The switch the Node SDK has, by the same name.
    run(WebApplicationType.SERVLET, Map.of("LOADLINE_HTTP", "off"));
    assertEquals(0, context.getBeanNamesForType(LoadlineFilter.class).length);
    assertEquals(1, context.getBeanNamesForType(Loadline.class).length);

    agent.received.clear();
    run(WebApplicationType.SERVLET, null, "loadline.enabled=false");
    assertEquals(0, context.getBeanNamesForType(LoadlineFilter.class).length);
    assertEquals(0, context.getBeanNamesForType(Loadline.class).length);
    assertEquals(200, status(get("/work")));

    run(WebApplicationType.SERVLET, Map.of("LOADLINE_DISABLED", "1"));
    assertEquals(0, context.getBeanNamesForType(Loadline.class).length);
    Await.sleep(100);
    assertEquals(0, agent.of("hello").size(), "nothing connected");
  }

  @Test
  void theAgentsOwnEnvironmentVariablesDoNotStopTheApplication() throws Exception {
    agent = new FakeAgent(FakeAgent.welcome()).listen();
    // `loadline run` is configured through variables that Spring Boot offers
    // to the `loadline.*` properties too, and its workers inherit them.
    Map<String, Object> environment = new HashMap<>();
    environment.put("LOADLINE_HTTP", "on");
    environment.put("LOADLINE_LISTEN", "8080");
    environment.put("LOADLINE_WORKERS", "auto");
    environment.put("LOADLINE_PROFILE", "nonsense");
    environment.put("LOADLINE_HOLD", "a while");
    environment.put("LOADLINE_MAX_THREADS", "many");
    environment.put("LOADLINE_RUNTIME", "perhaps");
    environment.put("LOADLINE_NAME", "orders");
    environment.put("LOADLINE_WORKER", "0");
    run(WebApplicationType.SERVLET, environment);

    assertEquals(1, context.getBeanNamesForType(LoadlineFilter.class).length);
    LoadlineProperties properties = context.getBean(LoadlineProperties.class);
    assertTrue(properties.getHttp().isEnabled());
    assertEquals("http", properties.getHttp().getPool());
    assertEquals(Duration.ofSeconds(5), properties.getHold());
    assertEquals("orders", properties.getName());
    assertEquals(200, status(get("/work")));
    Await.until(() -> agent.of("pool").size() == 1, 5000, "the http pool to be declared");
  }

  @Test
  void anApplicationThatServesNoHttpStillReportsOnItself() throws Exception {
    agent = new FakeAgent(FakeAgent.welcome()).listen();
    run(WebApplicationType.NONE, null);
    assertEquals(0, context.getBeanNamesForType(LoadlineFilter.class).length);
    Loadline loadline = context.getBean(Loadline.class);
    Await.until(() -> loadline.status().connected(), 5000, "connection");
    Await.until(() -> !agent.of("report").isEmpty(), 5000, "a report");
    assertTrue(object(lastReport().get("runtime")).containsKey("threads"));
  }
}
