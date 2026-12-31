# Configuration

loadline is meant to run without any. Everything on this page is for the cases
where it knows less than you do.

Every option is a command-line flag and an environment variable: `--profile
latency` and `LOADLINE_PROFILE=latency` are the same thing. Flags win.
Durations are written `250ms`, `10s`, `2m`; sizes `512MiB`, `1GiB`.

## The one choice worth making: the profile

| Profile | For | Latency may grow to | Waits for a slot | Reaction |
|---|---|---|---|---|
| `latency` | APIs that people or other services wait on | 1.5 × normal | 100 ms | quick to cut, careful to grow |
| `balanced` (default) | anything | 2 × normal | 500 ms | |
| `throughput` | queue consumers, batch work | 3 × normal | 5 s | tolerates latency to keep utilization high |

"Normal" is the latency loadline measured while the service was not under
strain. It is learned, and re-learned when the service changes.

SDK pools can each have their own profile (`loadline.pool('emails', {profile:
'throughput'})`), so one process can serve an API strictly and drain a queue
greedily.

## Limits you already know

| Option | |
|---|---|
| `--max-concurrency N` | A ceiling for each pool that loadline will not raise the limit above. Use it when you know a hard limit that loadline cannot see coming, such as a memory cliff reached faster than a quarter of a second. Leave room below that limit: critical work may go a tenth over it, a pool declared by an SDK can name its own ceiling, and each SDK process gets at least one slot (see [limitations](limitations.md)) |
| `--min-concurrency N` | A floor it will never go below. Default 1 |
| `--initial-concurrency N` | Start limited instead of unlimited. By default loadline lets everything through until it has evidence |
| `--latency-target 200ms` | An absolute latency to stay under, in addition to the learned one. The stricter of the two applies |
| `--cpus N` | The CPUs the service may use, such as `1`, `0.5` or `500m`, where no container limit says so. The `cpu` signal then measures what the service's own processes use, all their threads counted, against that allowance, whatever else the machine is doing. `--workers auto` follows it too |

## Signals

loadline lowers the limit when one of these says the node is at its line:

| Signal | Source | At its line when |
|---|---|---|
| latency | every request or message | above the profile's multiple of normal, or `--latency-target` |
| backlog | work in flight | work keeps piling up while throughput does not rise |
| `cpu` | cgroup, `--cpus`, or the host | the service has used up the CPU it is allowed: 90% of it for `latency`, 95% for `balanced`. Never for `throughput` |
| `main_thread` | Node SDK. On Linux, also the operating system, for a single-threaded runtime (Node, Python, Ruby) started by `loadline run` without an SDK | the one thread that all of a process's work passes through is busy 90% of the time (`latency`) or 95% (`balanced`), garbage collection not counted. Never for `throughput` |
| `memory` | cgroup, or the host | close to the memory limit, and rising |
| `cpu_stall`, `memory_stall` | Linux pressure stall information | processes are waiting for CPU, or for memory to be reclaimed |
| `event_loop_delay` | Node SDK | the event loop runs 75 / 150 / 500 ms late (by profile) |
| `heap` | Node SDK, JVM SDK | 85% of the heap limit is still in use after a full collection (88% for `throughput`) |
| `threads` | JVM SDK, when given `loadline.max-threads` | the number of live threads in the JVM reaches that ceiling |
| your own | `loadline.pressure(name, value)` | `value` reaches 1 |

`--ignore-signal NAME` (repeatable) takes a resource signal out of the
decision, for a service where it does not mean what loadline assumes: a cache
that is supposed to fill the memory, a batch job that is supposed to use every
CPU. Latency and backlog cannot be ignored. loadline also stops listening to a
resource signal by itself when lowering the limit costs throughput and does not
move the signal; it says so in the status when it does.

`--observe-only` measures and reports what loadline would do, and limits
nothing. It is the way to try it on a production service: the status and the
log show each "would limit" decision with its reason. The load factor is
reported too: once the service has been over its line, loadline knows the rate
it got work done at there, and measures demand against that.

## Running the service (`loadline run`)

| Option | Default | |
|---|---|---|
| `--listen PORT` | none | Accept HTTP here and pass it on to the service. Without it loadline only supervises, and limits through the SDK |
| `--workers N` | `auto` | Worker processes. `auto` is one per CPU for single-threaded runtimes (Node, Python, Ruby) when proxying, otherwise one |
| `--min-workers`, `--max-workers` | | Bounds for the automatic starting count and memory-based adjustments. An explicit worker count must fall within them |
| `--port N` | | The service listens on a fixed port instead of the one in `$PORT` (one worker only, and replacing it is a restart with a short gap) |
| `--port-env NAME` | `PORT` | The variable that tells a worker its port |
| `--grace 10s` | | Time a worker gets to finish its work when stopped |
| `--startup-timeout 60s` | | Time a worker gets to start accepting connections |
| `--worker-max-memory 1GiB` | none | Replace a worker that grows beyond this |
| `--no-inject` | | Do not load the SDK into Node services automatically |

Each worker is started with `PORT` set to a port of its own; the service
listens there and loadline balances requests across the workers. A worker that
exits is restarted; if it died of memory exhaustion, the limit is lowered to
below what was in flight when it died.

## The proxy (`--listen`)

| Option | Default | |
|---|---|---|
| `--queue-timeout 500ms` | by profile | How long a request may wait for a free slot |
| `--shed-status 503` | 503 | Status for requests that are turned away. They also carry `retry-after: 1` and `x-loadline: shed` |
| `--health-path /healthz` | none | Repeatable. Explicit paths replace automatic probe detection by User-Agent. Only matching paths receive automatic priority |
| `--trust-priority-header` | off | Honour `x-loadline-priority: critical|normal|low` from callers. Only behind something that controls that header |
| `--load-header` | off | Add an `endpoint-load-metrics` response header (ORCA text format) with the node's load, for load balancers that can use it |

The proxy speaks HTTP/1.1 on both sides. It does not terminate TLS and does not
speak HTTP/2; put it behind whatever does.

## Next to the service (`loadline agent`)

`loadline agent` takes the same options as `run` except the worker ones, plus:

| Option | |
|---|---|
| `--upstream PORT` | With `--listen`: the local port of the service |
| `--exit-with-parent` | Stop when the process that started the agent is gone. Used by SDKs that start their own |

## Outputs

| Option | Default | |
|---|---|---|
| `--admin HOST:PORT` | `127.0.0.1:9191` | `/status` (JSON), `/metrics` (Prometheus), `/health`. `off` to disable. No authentication: keep it on the loopback or a private network |
| `--emit emf` | none | CloudWatch metrics through the Embedded Metric Format, on stdout. `emf:PATH` writes to a file |
| `--emit statsd://HOST:PORT` | none | StatsD gauges with DogStatsD-style tags |
| `--emit-interval 10s` | | |
| `--name NAME` | directory name | The service's name in metrics |
| `--log-format json` | `text` | One JSON object per log line (`ts`, `level`, `logger`, `msg`) |
| `--quiet` | | Log errors only |

## Files

| Option | Default | |
|---|---|---|
| `--socket PATH` | `run`: a path of its own in the temp directory. `agent`: `/tmp/loadline.sock` | The Unix socket SDKs connect to. `run` gives it to the workers as `LOADLINE_SOCKET` |
| `--socket-mode 600` | `600` | Permissions of the socket, octal. Widen it only to let a service running as another user connect |
| `--state-file PATH` | `loadline-<name>.state.json` in the temp directory | What was learned (limits per pool), so that a restart does not start from nothing. `off` to disable |

## Environment variables read by the Node SDK

| Variable | |
|---|---|
| `LOADLINE_SOCKET` | Where the agent is. Set by `loadline run` |
| `LOADLINE_DISABLED=1` | Do nothing at all |
| `LOADLINE_HTTP=off` | Do not gate HTTP servers when preloaded |
| `LOADLINE_CONSUMERS=off` | Do not instrument known consumer libraries when preloaded |
| `LOADLINE_PROFILE` | Profile, when the SDK starts its own agent |
| `LOADLINE_BIN` | Path of the `loadline` binary, instead of the one that came with the package |
| `NODE_DEBUG=loadline` | Log connection events to stderr |

## Environment variables read by the JVM SDK

A Spring Boot service can set the same things as properties
(`loadline.enabled`, `loadline.http.enabled` and so on): see the
[SDK's README](../sdk/java/README.md).

| Variable | |
|---|---|
| `LOADLINE_SOCKET` | Where the agent is. Set by `loadline run` |
| `LOADLINE_DISABLED=1` | Do nothing at all |
| `LOADLINE_HTTP=off` | Do not add the filter that limits HTTP in a Spring Boot service |
| `LOADLINE_PROFILE` | Profile, when the SDK starts its own agent |
| `LOADLINE_BIN` | Path of the `loadline` binary, when it is not on the `PATH` |
| `LOADLINE_MAX_THREADS` | The number of live threads the JVM must stay under. Without it the thread count is reported and not acted on |
| `LOADLINE_DEBUG=1` | Log connection events to stderr |
