# Operating loadline

## Reading the status

```bash
loadline status            # once
loadline status --watch    # refreshed every second
loadline status --json     # the whole document, for scripts
```

```
orders (run mode, latency profile)  up 0m16s  load factor 2.6
node: 12.0 cpus, cpu 42%, memory 81%  pressure 0.2 (event_loop_delay)

POOL  LIMIT  IN FLIGHT  USED  PHASE   LATENCY  BASELINE  RATE/s  PEAK/s  SHED/s  BY
http  11     10         93%   steady  34.7ms   27.1ms    278     278     479     proxy

WORKER  PID    PORT   STATE  IN FLIGHT  CPU  MEMORY  RESTARTS
0       47764  62316  ready  5          0.7  297MiB  0
1       47765  62317  ready  6          0.7  143MiB  0

SDK           PID    POOLS  LOOP DELAY  LOOP BUSY  HEAP  GC   MEMORY
node 24.24.0  47765  -      13.6ms      71%        0%    4%   143MiB
node 24.24.0  47764  -      18.9ms      72%        0%    10%  309MiB

recent decisions
    10s ago  [http] limit unlimited -> 27: latency 62.2ms over threshold 40.6ms (baseline 27.1ms)
     8s ago  [http] limit 27 -> 12: latency 115.2ms over threshold 40.6ms (baseline 27.1ms)
     6s ago  [http] limit 12 -> 8: latency 44.1ms over threshold 40.6ms (baseline 27.1ms)
```

This is a service being sent more than two and a half times what it can
serve at the latency it was asked to keep. Line by line:

- **load factor 2.6**: demand over capacity. The number to scale on.
- **node**: the CPUs and memory the service is allowed, how much of them is
  in use, and the resource signal closest to its target (`pressure 1.0` is at
  the target).
- **POOL**: one line per class of work. `LIMIT` is the concurrency allowed
  (`none` until there has been a reason for one). `LATENCY` against
  `BASELINE` is how loadline judges congestion. `SHED/s` is work being turned
  away. `BY` says who enforces the limit: the proxy, or the SDK inside the
  service.
- **WORKER**: the processes loadline started.
- **SDK**: what each process reports about itself.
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

The start line includes the service's command line. If secrets are passed as
arguments (they should not be), they will be in the log.

loadline never logs request contents, headers, paths or client addresses. It
does not see message bodies at all. What it stores and emits is listed in
[privacy and data](compliance/privacy-and-data.md).

## Signals

| Signal | |
|---|---|
| `SIGTERM`, `SIGINT` | Stop taking work, report unhealthy, let work in flight finish (up to `--grace`), stop the workers, exit 0. A second signal skips the wait |
| `SIGHUP` | Replace the workers one at a time, without dropping requests. Use it to reload the service's code or configuration |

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
draining` after `SIGTERM`. Use it for readiness. It deliberately does not
turn unhealthy when the service is overloaded: an overloaded node that is
shedding is working as intended, and removing it would overload the next one.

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
