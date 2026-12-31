# What loadline does not do

Stated plainly, so that nobody finds out in production.

## Things it cannot see coming

**A cliff closer than one control window.** loadline reconsiders the limit
every 250 ms, on measurements that are up to 250 ms old. If load steps up so
fast that a process runs out of memory within that time, the first process to
do so is lost. loadline then lowers the limit to below what was in flight,
remembers it across restarts, and the crashes stop: in the memory scenario of
`examples/demo.js`, where each request holds 6% of the heap and traffic
quintuples in an instant, an unprotected service crash-loops for the whole
overload and a protected one loses up to three workers in the first second or
two and none after. If you know such a limit in advance, give it:
`--max-concurrency`.

**A service that is saturated from its first request and whose latency never
changes.** With nothing to compare against, loadline finds the knee by
cutting until a cut costs throughput. That works, but it takes a few cuts.

**Trouble that does not show in latency, backlog or any resource it reads.**
A dependency's rate limit, a connection pool, a lock. Report it yourself with
`loadline.pressure(name, value)` and it is treated like any other signal.

## Things it does not handle

- **Long-lived connections as work.** A stream that stays open is not a unit
  of work with a duration. A WebSocket handshake takes a slot like any other
  request, and the upgraded connection then holds none; a server-sent event
  stream gives its slot back once it has started. The number of open
  connections is not limited.
- **TLS and HTTP/2 in the proxy.** It speaks HTTP/1.1 on both sides. Put it
  behind the load balancer, ingress or mesh sidecar that terminates those.
- **cgroup v1.** Container limits are read from cgroup v2. On v1, loadline
  falls back to host readings and its own processes' usage.
- **Windows.**
- **Fairness between tenants or routes.** There is one limit per pool, and
  three priorities within it. loadline protects the node; it is not a rate
  limiter or a quota system.
- **Requests already accepted.** When the limit drops, work in flight is left
  to finish. Nothing is cancelled.

## Things to know

- **macOS is for development.** It works, and the test suite runs there, but
  there are no cgroups or pressure stall information, so resource signals
  come from host-wide readings and the processes' own usage.
- **A thread is only read where it can be.** How busy a process's main
  thread is comes from the Node SDK, or on Linux from the operating system
  for Node, Python and Ruby services that `loadline run` starts. Elsewhere
  (a sidecar without an SDK, macOS without an SDK, other runtimes) a
  single-threaded process that is full shows up in latency only.
- **Work that never waits cannot be held below 100%.** loadline decides how
  much work is in flight, not how fast one piece of it runs. A loop that
  computes without ever waiting keeps its thread busy all of the time with a
  single piece in flight; keeping it at 90% would take pauses between
  pieces, which loadline does not add. Work that waits for something in
  between (the next message, a reply) is what a limit can thin out.
- **A sidecar sees its own container.** `loadline agent` in a separate
  container reads that container's CPU and memory, not the service's. It
  still limits on latency and backlog, and on what the SDK reports from
  inside the service. Starting the service under `loadline run` in the same
  container avoids this.
- **Several processes share a pool's limit evenly.** A pool enforced by SDKs
  in several processes gives each an equal share, whether or not their load
  is equal. Each SDK gets at least one slot, so a pool with more clients than
  slots can exceed its configured maximum. Critical work has extra headroom
  in both the SDKs and proxy. Leave room for these exceptions when sizing
  against a memory cliff.
- **Health-check detection by user agent can be spoofed.** Requests that
  claim to be from a load balancer's health checker are let in ahead of
  others. Behind a load balancer that is fine; a service reachable directly
  by untrusted clients should name its health check with `--health-path`
  instead of relying on it, and should not use `--trust-priority-header`.
- **Memory that creeps.** A memory level once reached is assumed to stay.
  A service that leaks slowly is therefore limited more and more, which is
  the right response to the leak but will not fix it. `--worker-max-memory`
  replaces a worker that has grown too large.
- **Heap readings on Node before 18.15** come from a less exact source and
  read low. The SDK works from Node 18.0.
- **The admin port has no authentication.** It listens on the loopback by
  default. It exposes operational numbers, not request data.

## Not built yet

- SDKs for other runtimes than Node.js and the JVM. The
  [protocol](protocol.md) is small, and Go (goroutines, `GOMEMLIMIT`) is the
  obvious next one. Until then such services get the proxy and the node-level
  signals, which need no SDK.
- In the [JVM SDK](../sdk/java/README.md): reactive services. HTTP is limited
  in the process by a servlet filter, so WebFlux on Netty gets the proxy, and
  from the SDK only the JVM's readings and the pools. The thread count is
  acted on only when the service says how many threads are too many
  (`loadline.max-threads`): the agent does not read it by itself yet. Resident
  memory is reported on Linux only. Message listeners (Kafka, JMS, SQS) are
  not recognised by themselves; they take one line
  (`loadline.consumer(handler)`).
- An in-process brake for the heap cliff described above: holding new work
  inside the process the moment its heap is nearly full, without waiting for
  the next control window.
- Automatic support for more consumer libraries. Today `sqs-consumer` is
  recognised by itself; anything else takes one line (`loadline.consumer(handler)`).
