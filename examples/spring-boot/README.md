# A Spring Boot service with loadline

A Spring Boot service that knows nothing about loadline. The
[JVM SDK](../../sdk/java/README.md) is a dependency in [`pom.xml`](pom.xml),
and that is all: there is no code for it in
[`Application.java`](src/main/java/example/Application.java) and no setting
for it in `application.properties`.

## Run it

From the root of the repository:

```bash
mise run example:spring
```

That builds the `loadline` binary, the SDK and this service, and starts the
service behind loadline on `http://127.0.0.1:8080`. In another terminal:

```bash
target/release/loadline status
```

```
SDK             PID    POOLS  LOOP DELAY  LOOP BUSY  CPU  HEAP  GC  MEMORY
java 21.0.13.1  61873  -      -           -          1.2  0%    0%  -
```

The line at the bottom is the JVM reporting on itself: the heap still in use
after a collection, as a share of its maximum, and the share of time spent
collecting. The pool above it is marked `proxy`: requests are limited by
loadline in front of the JVM, and the SDK does not limit them a second time.

## What happens without `loadline run`

```bash
java -jar examples/spring-boot/target/spring-boot-example.jar
```

The SDK looks for a `loadline` binary on the `PATH` (or where `LOADLINE_BIN`
says), starts an agent, and limits HTTP inside the JVM with a servlet filter.
The pool is then marked `sdk`. With no binary to be found, the service runs
as if the dependency were not there.

## Make it work

Like [`examples/server.js`](../server.js), each request waits on a
"dependency", uses some CPU and can hold memory:

| Variable | Default | |
|---|---|---|
| `WAIT_MS` | `20` | Time spent waiting, per request |
| `CPU_MS` | `5` | CPU work per request |
| `HOLD_KB` | `0` | Memory a request holds while it is in flight |

```bash
CPU_MS=20 mise run example:spring
```

Then give it more than it can serve, and watch `loadline status` while it
does: 150 requests a second for ten seconds, 800 for twenty, 150 again.

```bash
node examples/loadgen.js http://127.0.0.1:8080/ 10:150,20:800,10:150
```
