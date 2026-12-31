# How loadline works

## The problem with averages

A service is usually protected by two things: an autoscaler that adds nodes
when average CPU passes some number, and hope. Both fail the same way.

Average CPU is a poor proxy for "full". A Node process pinned at 100% of one
core reads as 12% on an 8-core machine. A service waiting on a slow database
is drowning at 20% CPU. A JVM that has run out of heap is collecting garbage,
not serving. The threshold is set by hand, per service, by someone guessing,
and it is either too low (you pay for idle machines) or too high (the node
falls over before the autoscaler notices).

And when a node does take more than it can handle, it does not slow down
gracefully. Latency climbs, callers time out and retry, the retries add load,
memory fills with requests nobody is waiting for any more, and the node dies
or hangs. Its traffic moves to its neighbours, which then go the same way.
That is how one overloaded node becomes an incident.

## What loadline does instead

It measures the thing itself. Every unit of work (an HTTP request, a queue
message) tells loadline when it starts and when it ends. From that, and from
what the operating system and the runtime say, loadline works out how much
concurrent work the node can carry before it degrades: its line.

Then it does three things with that number:

1. **Holds the service at the line.** Work beyond it waits briefly and is then
   turned away cheaply (an HTTP `503` with `retry-after`, or a consumer that
   stops fetching), instead of being accepted and making everything slower.
2. **Reports how full the node is** as one number, the load factor, that an
   autoscaler can act on without anybody choosing a CPU threshold.
3. **Keeps learning.** The line moves when the service, its dependencies or
   its neighbours change, and loadline follows it.

## The limit

The unit is concurrency: work in flight at the same time. It is the one
quantity that means the same for a request and a message, that can be
enforced locally with a counter, and that a service's capacity is naturally
expressed in.

### Starting open

loadline starts with no limit. A service that never gets into trouble is
never touched; there is no slow start to wait through and nothing to
configure. While open, loadline learns what normal looks like: the latency of
work when the node is not under strain (its *baseline*), and the throughput
that goes with each level of concurrency.

### What makes it act

A limit appears when there is evidence that the node is past its line:

- **Latency.** Work takes longer than the profile allows: 1.5×, 2× or 3× the
  baseline for `latency`, `balanced` and `throughput`, or an absolute
  `--latency-target`.
- **Backlog.** Work in flight keeps growing while throughput does not: more is
  being accepted than is being finished.
- **Resource pressure.** A resource is at its target: the CPU the container is
  allowed, memory near its limit and still rising, processes stalled waiting
  for CPU or memory (Linux pressure stall information), the one thread of a
  single-threaded process busy nearly all of the time, a Node event loop
  running late, a V8 heap still nearly full after a full collection, or a
  signal the application reports itself.
- **A crash.** A worker died of resource exhaustion. The limit goes to below
  what was in flight when it died, and that is remembered across restarts.

### Where the limit goes

Up to a point, a service handles more concurrent work at the same latency.
Past that point, the knee, extra work only queues inside the service: latency
rises with concurrency and throughput stays flat. Two measurements describe
the curve: the baseline latency, and the capacity (the highest throughput
seen). Their product is the concurrency at the knee, and loadline aims
slightly past it, where latency is what the profile tolerates:

```
limit = capacity × tolerance × baseline latency
```

This is the idea behind TCP BBR, applied to requests instead of packets.
Because the target comes from throughput, which is current, and not from
latency samples, which lag by one request, applying it repeatedly does not
overshoot.

The first cut is an experiment, so it is decisive: it leaves at most 70% of
the concurrency in use, and at least half until a cut has been shown to help.

### Not every slowdown is this node's fault

This is the part that naive limiters get wrong, and it matters most in
exactly the incidents loadline exists for.

If a service is slow because its database is slow, lowering its concurrency
does not help: latency stays high, and throughput falls in proportion to the
limit. A limiter that only watches latency will then lower the limit again,
and again, until the service does nothing at all: it has turned a slow
dependency into an outage.

So loadline judges every cut by what it bought. After lowering the limit it
compares throughput before and after:

- Throughput held up while concurrency fell: the node really was over its
  line. The cut stays.
- Throughput fell with the limit: the bottleneck is somewhere else. loadline
  restores the limit, takes the new latency as the baseline, and says so in
  the status ("throughput fell with the limit, so this node is not the
  bottleneck").

The same test applies to resource signals. If cutting concurrency costs
throughput and does not move the signal, the work in flight is not what is
causing it (a cache that fills memory by design, a neighbour using the CPU),
and loadline stops listening to that signal until it rises further.

### Whose CPU is it

In a container, CPU and memory readings come from the container's own cgroup
and mean what they say. On a shared machine they do not: a host at 95% CPU
may be busy with something else entirely, and shedding this service's traffic
would not help. There, loadline counts only its own share: what the service's
processes use against what is left for them, discounted when other programs
use more of the machine than the service does. If it cannot tell what the
service itself uses, it does not use the signal.

### One thread

A Node process runs all of its JavaScript on one thread. When that thread has
no idle time left the process is full, and nothing at the level of the node
shows it: on an eight-core machine it reads as 12% CPU. So loadline reads the
thread itself. The Node SDK reports how much of the time the event loop is
busy, with garbage collection taken out (V8 collects in the loop's idle time,
so a half-loaded loop that allocates a lot looks busy all of the time). For a
single-threaded runtime that `loadline run` starts without an SDK, on Linux,
the operating system's account of the main thread's CPU time is used instead.
The line is 90% busy for `latency`, 95% for `balanced`.

That is not the whole process, though. Node does other work on other threads:
V8 compiles and collects there, and file, DNS and compression calls run on a
thread pool. A consumer that makes HTTP requests can use a CPU and a quarter
while its event loop is the bottleneck. The `cpu` signal covers that side: it
counts every thread of the service's processes against what the service may
use, which is the container's CPU limit or, without one, what `--cpus` says.
Whichever line is reached first holds the limit.

A thread that is busy all of the time is a reading at the top of its range:
it looks the same with a tenth too much work as with ten times too much.
Other resource signals lower the limit in proportion to how far over the line
they are, which for this one would be a nudge every couple of seconds while
the process stays unresponsive. So a full thread gets a decisive cut, to 70%
of what is in flight, and half of what is left if it is still full a second
later. Going too far costs a few seconds of growing back; not going far
enough costs the service.

For the same reason it takes more to conclude that a full thread is not the
work's doing. That a reading stayed where it was after a cut is evidence only
if it could have moved, and this one cannot until the cut reaches what the
thread carries. So the question is asked after the limit is down to less
than a third, not after the first quarter is gone. A thread that lost half
its CPU to something else on the machine looks just like this, and is the
work's doing all the same: the same work now fills it.

### Growing back

When the evidence is gone, the limit grows: up to 30% a second, and only
while the work actually uses the limit. Growth slows as a resource signal
nears its line and stops just short of it: the line is a ceiling, and a limit
that only stopped on it would spend its time slightly over. A reading is
also about a second behind the limit, so it is set against the limit of a
second ago, and growth goes no further than that says there is room for;
without this, a limit that grows 30% a second is through the line before the
reading shows it. It stops as soon as latency says so, too. A node
that was saved from an overload is back to full capacity seconds after the
overload ends.

### Memory is a cliff

CPU degrades gently: too much work, and everything gets slower. Memory does
not. One request too many and the process is gone, along with everything it
was doing. So memory signals are treated differently: they act earlier, they
are not smoothed away, and they are sticky (a level once reached is assumed to
stay, because memory rarely comes back by itself). For Node, the heap reading
is taken right after full garbage collections, against the real old-space
limit, because that is the number that predicts `JavaScript heap out of
memory`. For a JVM it is what the heap's memory pools still held after their
last collection, against the maximum heap: a JVM fills its heap before it
collects, so what is allocated at a given moment says nothing, and what
survives says how close `OutOfMemoryError` is.

## Who is turned away

When there is a limit, not all work is equal:

- **Health checks** from load balancers and orchestrators are let in ahead of
  other traffic. A node that is shedding is healthy and must not be taken out
  for being busy.
- **Priorities.** `critical` work may exceed the limit by a tenth; `low` work
  is admitted only up to four fifths of it. Whole pools have priorities too:
  under resource pressure, low-priority pools back off first.
- **A short wait** before turning anything away (100 ms, 500 ms or 5 s by
  profile) rides out bursts without failing anything. The line of waiting
  work is kept short, because a long queue only converts overload into
  latency.

## The load factor

The load factor is demand over measured capacity:

- **Below 1**: the share of the node's capacity in use. 0.5 is half full.
- **1**: full.
- **Above 1**: more work is arriving than the node can take, by that factor.
  2 means twice the capacity is being asked for, and the excess is being
  turned away.

It is the number to scale on, and unlike CPU it needs no per-service
threshold: "keep the nodes 70% full" means the same for every service. Until a
node has ever been limited its capacity is unknown, and the load factor then
reports how close its resources are to their targets.

See [autoscaling](autoscaling.md).

## The pieces

```
                         ┌──────────────── loadline (one small process) ───────────────┐
 clients ──HTTP──▶ proxy ─┤ admission      control loop        measurements             │
                         │ per pool   ◀── every 250 ms ◀── latency, in flight, cgroup, │
                         │                                   PSI, SDK reports           │
                         └──────┬───────────────▲──────────────────┬───────────────────┘
                                │ requests      │ reports          │ /status /metrics
                                ▼               │ limits           ▼
                         worker processes ── SDK (Unix socket) ─▶ autoscaler, dashboards
```

- **The agent** is one Rust binary of about 2.5 MB with no dependencies. It
  owns the algorithm and everything learned. `loadline run` starts the
  service's processes under it; `loadline agent` runs next to a service that
  is started some other way.
- **The proxy** (optional) accepts HTTP, enforces the limit and passes
  requests on. It is what protects a service that has no SDK at all.
- **The SDK** (optional) lives in the service's process. It reports what only
  the process knows (event loop, heap), and it enforces limits on work that
  does not arrive over HTTP: queue consumers, background jobs. It talks to
  the agent over a Unix socket a few times a second; admitting work costs no
  round trip. If the agent is gone, the SDK lets everything through.

The control algorithm is a library of its own, [`loadline-core`](../crates/loadline-core),
with no dependencies and a deterministic simulator. `loadline simulate` replays
overload scenarios against it, with and without the limiter, in milliseconds;
the same scenarios are its test suite.
