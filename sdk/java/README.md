# loadline for the JVM

Overload protection for JVM services. loadline finds out how much concurrent
work your process can carry, holds it at that line, and turns the excess away
before it does damage: no more thread pools that fill up until every request
times out, no more JVM that spends a traffic spike collecting garbage on its
way to `java.lang.OutOfMemoryError`.

This artifact is the JVM SDK. It has no dependencies. The `loadline` binary
it talks to is [installed separately](https://github.com/utluiz/loadline#install);
for what loadline is and how it decides, see the
[project README](https://github.com/utluiz/loadline#readme).

```xml
<dependency>
  <groupId>io.github.utluiz</groupId>
  <artifactId>loadline</artifactId>
  <version>0.1.0</version>
</dependency>
```

```kotlin
implementation("io.github.utluiz:loadline:0.1.0")
```

## Spring Boot: no code changes

Add the dependency. That is all. From then on:

- **Every HTTP request is limited**, whatever sits on top of the servlet
  container (Spring MVC, or anything else that is reached through it).
  Requests beyond what the process can handle wait briefly and are then
  answered `503` with `Retry-After`, instead of being accepted and making
  every request slow.
- **The process reports on itself**: the heap still in use after a garbage
  collection against its maximum, the share of time spent collecting, the
  number of live threads, CPU. These are what tell loadline that a JVM is in
  trouble while the machine's CPU still reads 12%.

Nothing is limited until there is evidence of trouble, and if loadline itself
has a problem your service runs as if it were not there.

If the service is started with [`loadline run`](https://github.com/utluiz/loadline/blob/main/docs/deployment.md),
loadline's proxy limits HTTP in front of the JVM and the SDK leaves it to the
proxy:

```bash
loadline run --listen 8080 -- java -jar service.jar
```

Give the service the port loadline chose for it (`server.port=${PORT:8080}`).
Started on its own, the service looks for the `loadline` binary on the `PATH`,
starts an agent, and limits HTTP inside the process:

```bash
java -jar service.jar
```

Everything is optional, in `application.properties` or any other property
source:

| Property | Default | |
|---|---|---|
| `loadline.enabled` | `true` | `false` removes loadline altogether |
| `loadline.http.enabled` | `true` | `false` leaves HTTP alone; the JVM still reports on itself |
| `loadline.http.health-paths` | | Prioritized paths after the context path, such as `/actuator/health`. A nonempty list replaces User-Agent detection |
| `loadline.http.queue-timeout` | by profile: `100ms`, `500ms`, `5s` | How long a request may wait for a slot |
| `loadline.http.profile` | the agent's | How strict to be: `latency`, `balanced`, `throughput` |
| `loadline.http.shed-status` | `503` | Status for requests that are turned away |
| `loadline.http.max`, `loadline.http.min` | | Bounds for the limit |
| `loadline.http.pool` | `http` | Name of the pool |
| `loadline.http.order` | ahead of the others | Where the filter sits among the filters |
| `loadline.max-threads` | | A thread count the JVM must stay under: see [below](#telling-loadline-what-it-cannot-see) |
| `loadline.socket`, `loadline.spawn`, `loadline.profile`, `loadline.name`, `loadline.runtime`, `loadline.hold`, `loadline.debug` | | The [options](#options) below. `loadline.name` defaults to `spring.application.name` |

The `Loadline` instance is a bean: inject it to use what follows.

## In code

For services without Spring Boot, and for work that is not an HTTP request.

```java
import loadline.Loadline;

Loadline loadline = Loadline.get().start();
```

### HTTP

`loadline.servlet.LoadlineFilter` is a servlet filter. Put it first in the
chain, so that a request that is turned away has cost nothing yet:

```java
FilterRegistration.Dynamic filter = context.addFilter("loadline", new LoadlineFilter());
filter.setAsyncSupported(true);
filter.addMappingForUrlPatterns(null, false, "/*");
```

```java
new LoadlineFilter(
    loadline,
    new HttpOptions()
        .profile(Profile.LATENCY)                  // how strict to be: LATENCY | BALANCED | THROUGHPUT
        .healthPaths(List.of("/healthz"))          // let in ahead of other traffic
        .queueTimeout(Duration.ofMillis(100))      // how long a request may wait for a slot
        .priority(request -> request.getRequestURI().startsWith("/batch") ? Priority.LOW : null));
```

In `web.xml` it takes the same settings as initialisation parameters (`pool`,
`profile`, `queue-timeout-ms`, `shed-status`, `health-paths`, `max`, `min`);
declare it with `<async-supported>true</async-supported>`.

### Thread pools

Wrap an executor, and its tasks become a pool of loadline's. At most the
limit run at a time; the rest wait their turn as they always did, and nothing
is rejected:

```java
ExecutorService reports = loadline.executor(Executors.newFixedThreadPool(32), "reports");

reports.submit(() -> render(report));
```

This is what turns "a thread pool of 32, because somebody chose 32" into a
number that is measured. Size the executor for the most you would ever want;
loadline finds how many of those threads are worth using.

### Consumers

Wrap the function that handles a message. While the process is at its limit,
calls wait, and a consumer that is waiting stops fetching:

```java
Consumer<Message> handle = loadline.consumer(message -> process(message));

queue.subscribe(handle);
```

Each kind of work can have its own pool, with its own limit, profile and
priority. Under resource pressure, low-priority pools give way first:

```java
Consumer<Email> emails = loadline.consumer("emails", new PoolOptions().priority(Priority.LOW), this::sendEmail);
Consumer<Order> orders = loadline.consumer("orders", new PoolOptions().priority(Priority.CRITICAL), this::handleOrder);
```

For a loop that fetches work, ask how much there is room for before fetching.
Until the agent sets a limit, `capacity(10)` subtracts work in flight from
ten. Once limited, it returns up to ten free slots per batch. The call does
not reserve them. Use one fetch loop and acquire before dispatch so the next
iteration sees queued jobs. Handle retries and acknowledgements according
to your queue's delivery contract.

```java
Pool pool = loadline.pool("jobs", new PoolOptions().profile(Profile.THROUGHPUT));
ExecutorService workers = Executors.newFixedThreadPool(10);

try {
  while (running) {
    int room = pool.capacity(10);
    for (Job job : queue.receive(room)) {
      Permit slot = pool.acquire(); // count each job before asking for another batch
      try {
        workers.execute(() -> {
          try (slot) {
            handle(job);
          }
        });
      } catch (RuntimeException rejected) {
        slot.release(false);
        throw rejected;
      }
    }
  }
} finally {
  workers.shutdown();
}
```

### Anything else

```java
Pool pool = loadline.pool("thumbnails");

pool.run(() -> render(image));                           // waits for a slot
pool.run(() -> render(image), Duration.ofMillis(200));   // or gives up: OverloadedException
pool.tryRun(() -> render(image));                        // only if a slot is free now
Thumbnail made = pool.call(() -> render(image));         // with a result

try (Permit permit = pool.acquire()) {                   // by hand
  render(image);
}
```

A call that is turned away throws an `OverloadedException`, which says which
pool and why (`reason()` is `FULL` or `TIMEOUT`). It is unchecked and carries
no stack trace: under overload it is thrown often.

### Telling loadline what it cannot see

```java
// Shown next to loadline's own numbers in status and metrics.
loadline.gauge("queue.depth", queue::size);

// A limit of your own, where 1 means "at the limit". loadline stops raising
// concurrency as it approaches 1 and lowers it beyond.
loadline.pressure("db-pool", () -> (double) dataSource.getActive() / dataSource.getMaximumPoolSize());
```

**Too many threads.** A JVM that keeps starting threads dies of it: each one
holds a stack, and the operating system or the container stops handing them
out. Only you know where that line is for your service, so say it, and
loadline backs off as the thread count gets there:

```java
Loadline.get().start(new LoadlineOptions().maxThreads(2000));   // or LOADLINE_MAX_THREADS=2000
```

**The heap limit** needs nothing from you: what is still in use after a
collection is compared with the maximum heap (`-Xmx`, or what the JVM chose
for the container), and loadline lowers the limit before that reaches the
point where the collector cannot keep up.

## What you see

```bash
loadline status
```

```
spring-boot-example (agent mode, balanced profile)  up 0m07s  load factor 0.0
node: 12.0 cpus, cpu 100%, memory 76%  pressure 0.0 (heap)

POOL  LIMIT  IN FLIGHT  USED  PHASE  LATENCY  BASELINE  RATE/s  PEAK/s  SHED/s  BY
http  none   8          -     open   29.4ms   28.2ms    252     319     0.0     sdk

SDK             PID    POOLS  LOOP DELAY  LOOP BUSY  CPU  HEAP  GC  MEMORY
java 21.0.13.1  62579  http   -           -          0.7  0%    1%  -
```

`HEAP` is the share of the maximum heap still in use after the last
collection, `GC` the share of time spent collecting. The two columns about an
event loop stay empty for a JVM.

`loadline.status()` returns the SDK's own view (connected or not, the limit
and work in flight per pool) for health endpoints and tests.

## How it behaves

- **Limits are enforced in the process.** Admitting a request is a counter
  comparison. The SDK reports to the agent four times a second and is told
  when a limit changes; no request waits on a round trip.
- **It fails open.** If the agent cannot be started or goes away, limits are
  kept for five seconds (it may be restarting) and then dropped. An exception
  inside loadline's filter or reporting never reaches your code.
- **One agent per machine or container is enough.** Without `loadline run`,
  the first process to call `start()` starts an agent if it finds the
  `loadline` binary, and the agent stops when that process exits. Several
  JVMs can share one: start it with `loadline agent`, and point each at it
  with `LOADLINE_SOCKET`.
- **Behind `loadline run --listen`**, HTTP is limited by loadline's proxy in
  front of the process, and the SDK does not limit it a second time. It still
  reports the JVM's readings and limits executors and consumers.
- **Asynchronous requests** (`DeferredResult`, `CompletableFuture`,
  `startAsync`) hold their slot until the response is complete.
  **Server-sent event streams** give theirs back once the stream has started.
- **Heap readings are of what survives a collection**, from the JVM's memory
  pool beans, not of what happens to be allocated at the moment: a JVM fills
  its heap before it collects, and that is not trouble. A part of the heap
  that has not been collected yet counts as empty, so the reading starts low
  in a young JVM; one that is near its limit collects all the time.
- **Virtual threads** are fine: a thread that waits for a slot parks and pins
  nothing. They are not counted as live threads by the JVM, so the thread
  signal is about platform threads.
- **Two threads of its own**, both daemons: one reads from the agent, one
  reports.

## Options

`Loadline.get().start(new LoadlineOptions()...)`:

| Option | Default | |
|---|---|---|
| `socket` | `LOADLINE_SOCKET` | Unix socket of the agent |
| `spawn` | `true` | Start an agent when there is none and the binary can be found |
| `profile` | `balanced` | For an agent this SDK starts |
| `name` | | Service name in metrics, for an agent this SDK starts |
| `runtime` | `true` | Report heap, garbage collection, thread and CPU readings |
| `hold` | 5 seconds | How long limits are kept after the agent goes away |
| `maxThreads` | `LOADLINE_MAX_THREADS` | The thread count the JVM must stay under |
| `debug` | `false` | Log connection events to stderr (also `LOADLINE_DEBUG=1`) |

Environment: `LOADLINE_DISABLED=1` turns the SDK into a no-op,
`LOADLINE_HTTP=off` switches off the filter that Spring Boot adds,
`LOADLINE_BIN` points at the `loadline` binary when it is not on the `PATH`.

The agent this SDK starts serves its status on `127.0.0.1:9191`. Two services
on one machine that each start an agent should each be given a port
(`LOADLINE_ADMIN=127.0.0.1:9192`) or share one agent (`LOADLINE_SOCKET`).

## Requirements

- Java 17 or later. Tested on 17, 21 and 25.
- For HTTP: a servlet container of the `jakarta.servlet` generation (Servlet
  6, as in Tomcat 10.1 and later). For the automatic setup: Spring Boot 3 or
  4. Tested with Spring Boot 3.5 and 4.2 on their embedded Tomcat; the filter
  uses nothing but the servlet API. Without a servlet container or Spring on
  the class path, the rest of the SDK works and neither is pulled in.
- Reactive services (WebFlux on Netty) have no servlet filter to hook into.
  They get the proxy (`loadline run`), and from the SDK the JVM's readings
  and the pools.
- Linux and macOS, where the agent runs. Elsewhere the SDK finds no agent and
  does nothing.
- An example to copy from: [`examples/spring-boot`](https://github.com/utluiz/loadline/tree/main/examples/spring-boot).

## Links

- [How loadline works](https://github.com/utluiz/loadline/blob/main/docs/how-it-works.md)
- [Configuration](https://github.com/utluiz/loadline/blob/main/docs/configuration.md)
- [What it does not do](https://github.com/utluiz/loadline/blob/main/docs/limitations.md)
- [Changelog](https://github.com/utluiz/loadline/blob/main/CHANGELOG.md)
- [Security policy](https://github.com/utluiz/loadline/blob/main/SECURITY.md)

MIT.
