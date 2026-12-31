# Deployment

There are three ways to put loadline in front of a service. They can be
combined, and they are listed from most to least protective.

| | You change | loadline sees | loadline controls |
|---|---|---|---|
| **Wrap the command** | how the service starts | latency, backlog, the container's CPU and memory, and with the SDK the runtime | HTTP admission, worker processes, and with the SDK consumers |
| **SDK only** | one `require`, or one flag | the same, minus worker supervision | whatever the SDK wraps: HTTP servers, consumers |
| **Sidecar** | nothing in the service | latency and backlog; its own container's resources | HTTP admission |

Ready-made files for each are in [`deploy/`](../deploy).

## Wrap the command

```bash
loadline run --listen 8080 -- node server.js
```

loadline listens on 8080, starts the service, and passes requests on. The
service is told which port to listen on through `$PORT` (use `--port-env` for
another variable, or `--port N` if the port is fixed in the service).

For single-threaded runtimes (Node, Python, Ruby) loadline starts one worker
per CPU the container is allowed and balances requests across them, which is
what `cluster`, gunicorn or Puma would otherwise be for. `--workers N` sets
the number; `--workers 1` leaves process management to the service.

A worker that dies is restarted. If memory runs short, loadline retires
workers down to `--min-workers` before the kernel starts killing them.

When the service has `@loadline/node` installed, loadline loads it into each
worker by itself (through `NODE_OPTIONS`), so the event loop and heap are
visible and queue consumers are limited too. `--no-inject` turns that off.

Without `--listen`, `loadline run -- node worker.js` only supervises: use it
for services that take no HTTP, such as queue consumers, with the SDK doing
the limiting.

### In a container

```dockerfile
COPY --from=ghcr.io/utluiz/loadline:0.1 /loadline /usr/local/bin/loadline
ENTRYPOINT ["loadline", "run", "--"]
CMD ["node", "server.js"]
```

The image `ghcr.io/utluiz/loadline` contains the one static binary
and nothing else (no shell, no libc), for `linux/amd64` and `linux/arm64`.
It runs on any base image, including Alpine and distroless. A full example
is [`deploy/docker/Dockerfile`](../deploy/docker/Dockerfile).

loadline forwards `SIGTERM` and `SIGINT`: it stops accepting, reports
unhealthy on `/health`, gives the workers `--grace` to finish, and exits with
status 0. Set the orchestrator's termination grace period longer than
`--grace`.

### On Kubernetes

[`deploy/kubernetes/deployment.yaml`](../deploy/kubernetes/deployment.yaml) is
a complete Deployment. The parts that matter:

- **Resource limits are the capacity configuration.** loadline reads the
  container's CPU and memory limits from its cgroup. A container without a
  CPU limit is measured against the CPUs of the node.
- **Readiness** checks `/__loadline/health` on the proxy port. It needs at
  least one worker accepting connections. A pod that is shedding load
  stays ready. For application dependencies, add a service-specific check.
- **Liveness** points at the service's own health check, through loadline.
  The example prioritizes the configured `/healthz` path.
- **The admin port** must listen on the pod's address for
  Prometheus to reach it (`LOADLINE_ADMIN=0.0.0.0:9191`). It has no
  authentication; do not put it in a Service.
- **An `emptyDir`** for the state file, so that what loadline learned
  survives a container restart.

Autoscaling on the load factor: [autoscaling](autoscaling.md).

### On ECS and Fargate

[`deploy/ecs/task-definition.json`](../deploy/ecs/task-definition.json). With
`LOADLINE_EMIT=emf`, loadline prints its metrics to stdout in CloudWatch's
Embedded Metric Format; the `awslogs` driver delivers them and CloudWatch
turns them into metrics in the `Loadline` namespace. No agent, no SDK and no
credentials are involved.

The container health check asks `/__loadline/health` on the proxy port, which
answers 503 until a worker is ready. ECS replaces a task whose check keeps
failing, so `startPeriod` has to cover the time the service takes to start.

### On a plain machine

[`deploy/systemd/orders.service`](../deploy/systemd/orders.service). If the
unit has `CPUQuota` or `MemoryMax`, loadline measures against those; otherwise
against the machine, counting only what the service itself uses.

## SDK only

For a Node service that should not be wrapped, or that takes no HTTP at all:

```bash
npm install @loadline/node
node --require @loadline/node/register server.js
```

The SDK starts its own agent (the binary comes with the package) and stops it
when the service exits. It gates every HTTP server in the process and
instruments the consumer libraries it knows. Details and the API for
everything else are in the [SDK's README](../sdk/node/README.md).

For a JVM service, the SDK is a dependency with nothing in it but itself:

```xml
<dependency>
  <groupId>io.github.utluiz</groupId>
  <artifactId>loadline</artifactId>
  <version>0.1.0</version>
</dependency>
```

A Spring Boot service needs no code: HTTP is limited by a servlet filter that
the SDK adds, and the JVM reports its heap after collection, its garbage
collection and its threads. The SDK starts an agent when it finds the
`loadline` binary on the `PATH` (in a container: the `COPY` line under
[In a container](#in-a-container)), and does nothing when it does not.
Details, servlet containers without Spring, thread pools and consumers are in
the [JVM SDK's README](../sdk/java/README.md).

Several processes on one machine can share an agent: start it once with
`loadline agent --socket /run/loadline.sock`, and point each process at it
with `LOADLINE_SOCKET`.

## Sidecar

For a service whose start command cannot be touched, in any language:

```bash
loadline agent --listen 8080 --upstream 3000
```

loadline accepts on 8080 and passes requests to the service on 3000. In
Kubernetes that is a second container in the pod:
[`deploy/kubernetes/sidecar.yaml`](../deploy/kubernetes/sidecar.yaml).

A sidecar reads the CPU and memory of its own container, not the service's,
and cannot restart the service. It still limits on latency and backlog, which
is what catches most overloads. If the service also loads the SDK and the two
containers share the socket through a volume, the service's event loop and
heap are visible too.

## Behind a load balancer

- loadline answers `503` with `retry-after: 1` and `x-loadline: shed` for
  requests it turns away. Make sure the load balancer does not treat a burst
  of 503s as the node being down; most count only health check results,
  which loadline lets through.
- If clients retry, they should back off. A client that retries immediately
  and forever turns shedding into a busy loop; `retry-after` is there to be
  honoured.
- `--load-header` adds an `endpoint-load-metrics` header (the ORCA text
  format) with the load factor to every response, for load balancers that
  weigh endpoints by reported load.

## Trying it without risk

```bash
loadline run --observe-only --listen 8080 -- node server.js
```

Everything is measured and nothing is limited. `loadline status` and the log
show every decision loadline would have made, with its reason. Run it through
a busy period, read what it says, then remove the flag.
