# Operating loadline

## Reading the status

```bash
loadline status            # once
loadline status --watch    # refreshed every second
loadline status --json     # the whole document, for scripts
```

```
orders (run mode, latency profile)  up 0m16s  load factor 2.3
node: 12.0 cpus, cpu 62%, memory 73%  pressure 0.8 (main_thread)

POOL  LIMIT  IN FLIGHT  USED  PHASE   LATENCY  BASELINE  RATE/s  PEAK/s  SHED/s  BY
http  11     11         93%   steady  37.9ms   26.6ms    286     289     451     proxy

WORKER  PID    PORT   STATE  IN FLIGHT  CPU  MEMORY  RESTARTS
0       36447  64618  ready  5          0.7  444MiB  0
1       36448  64619  ready  6          0.8  386MiB  0

SDK           PID    POOLS  LOOP DELAY  LOOP BUSY  CPU  HEAP  GC  MEMORY
node 24.24.0  36447  -      21.4ms      73%        0.7  0%    3%  444MiB
node 24.24.0  36448  -      18.6ms      75%        0.8  0%    4%  386MiB

recent decisions
    10s ago  [http] limit unlimited -> 30: latency 76.2ms over threshold 39.9ms (baseline 26.6ms)
     9s ago  [http] limit 30 -> 14: latency 98.2ms over threshold 39.9ms (baseline 26.6ms)
     6s ago  [http] limit 14 -> 9: latency 41.3ms over threshold 39.9ms (baseline 26.6ms)
```

This is a service being sent more than twice what it can serve at the
latency it was asked to keep. Line by line:

- **load factor 2.3**: demand over capacity. The number to scale on.
- **node**: the CPUs and memory the service is allowed, how much of them is
  in use, and the resource signal closest to its target (`pressure 1.0` is at
  the target).
- **POOL**: one line per class of work. `LIMIT` is the concurrency allowed
  (`none` until there has been a reason for one). `LATENCY` against
  `BASELINE` is how loadline judges congestion. `SHED/s` is work being turned
  away. `BY` says who enforces the limit: the proxy, or the SDK inside the
  service.
- **WORKER**: the processes loadline started.
- **SDK**: what each process reports about itself. A JVM has no event loop,
  so those two columns stay empty for it; its `HEAP` is what was still in use
  after a collection, as a share of the maximum heap. `CPU` is the CPUs the
  process uses, all of its threads counted: for Node that can be more than
  one, with the event loop only part of it.
- **recent decisions**: every change of the limit that mattered, with its
  reason. This is the first place to look when asking "why did it do that".

## Is it doing the right thing?

**It is shedding and I think the service could take more.** Look at the
reason in the decisions.

- *latency over threshold*: the threshold is the profile's multiple of the
  baseline. If the baseline is too low to be fair (it was learned at 3 a.m.),
  a looser profile or an explicit `--latency-target` is the answer.
- *`<signal>` pressure*: a resource is at its target. If that resource is
  meant to be full on this service, `--ignore-signal <signal>`.
- *process died with N in flight*: a worker ran out of memory. The limit is
  now below N and stays there; raise the memory limit, or fix what holds the
  memory.

**It is not shedding and the service is suffering.** loadline only knows what
it measures. Check that the work actually passes through it (`IN FLIGHT`
should move), and that the suffering shows in latency, backlog or a signal.
If the trouble is somewhere loadline cannot see, report it with
`loadline.pressure()`.

**The limit keeps going up and down.** Some movement at the line is normal:
loadline probes upward to find out whether the line has moved, and comes back
when it has not. Small adjustments are logged at most once every 30 seconds
per pool.

**"throughput fell with the limit, so this node is not the bottleneck".**
loadline lowered the limit, saw that it only cost throughput, and undid it.
Something downstream is slow. Nothing to fix in loadline; this message is it
refusing to make a slow dependency worse.

**"`<signal>` pressure stayed where it was … ignoring it until it rises".**
The same judgement for a resource signal: lowering concurrency did not move
it, so the work in flight is not its cause.

## Logs

One line per notable event, on stderr: start, each limit decision that
mattered, worker starts and exits, shutdown. `--log-format json` for log
collectors:

```json
{"ts":"2026-01-01T12:00:00.000Z","level":"info","logger":"loadline","msg":"[http] limit unlimited -> 28: latency 65.2ms over threshold 40.5ms (baseline 27.0ms)"}
```

Startup and launch errors identify the worker executable and omit its
arguments. Keep secrets out of arguments because process listings can still
show them.

loadline never logs request contents, headers, paths or client addresses. It
does not see message bodies at all. What it stores and emits is listed in
[privacy and data](compliance/privacy-and-data.md).

## Signals

| Signal | |
|---|---|
| `SIGTERM`, `SIGINT` | Stop taking work, report unhealthy, let work in flight finish (up to `--grace`), stop the workers, exit 0. A second signal skips the wait |
| `SIGHUP` | Replace the workers one at a time, without dropping requests. Use it to reload the service's code or configuration. With `--port` the one worker is restarted instead, since two processes cannot share its port: its requests finish, it stops, and requests are answered `503` with `Retry-After` until the new process listens |

## Restarts and what is remembered

The limits loadline has learned are written to the state file every 30
seconds and at shutdown, and read at start, so a restarted node does not have
to rediscover its line under load. The file holds a timestamp and one number per pool. It
is safe to delete.

Workers that exit are restarted by loadline, after a delay that doubles up to
ten seconds while a worker keeps failing and resets once it has run for half a
minute. Each exit is logged with its status, and counted under `RESTARTS` in
the status.

## Health

`GET /health` on the admin port answers `200 ok` while running and `503
draining` after `SIGTERM`. This checks the agent alone.

For proxy readiness, use `GET /__loadline/health` on the traffic port.
It returns 503 when no worker is ready or the proxy is draining. A service
that is shedding excess work stays ready. The check uses TCP connectivity
and cannot tell if application dependencies have finished starting.

## Upgrading

loadline keeps no state that an upgrade could invalidate: the state file is
re-learned if a new version cannot read it. The SDK protocol is versioned,
and within a version the agent and SDKs of different releases work together.
Replace the binary and restart.

To see what a new version would do before trusting it with production
traffic, run it with `--observe-only` first.

## Cost

The agent uses a few megabytes of memory and, per request through the proxy,
some tens of microseconds of CPU. It runs on two to four threads of its own so
that it does not compete with the service. The SDK adds a counter increment
per unit of work and one small message every 250 ms.
