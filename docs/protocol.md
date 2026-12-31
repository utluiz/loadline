# The SDK protocol

An SDK talks to the loadline agent over a Unix socket. The protocol is small on
purpose: anything that can open a socket and write JSON can be an SDK. This
page is everything needed to write one. The Node SDK in [`sdk/node`](../sdk/node)
is the reference; its `lib/client.js` and `lib/core.js` are about 350 lines.
The JVM SDK in [`sdk/java`](../sdk/java) is a second one, written from this
page, for a runtime with threads instead of an event loop.

Protocol version: **1**.

## The division of labour

The agent decides. It owns the measurements of the node, the control algorithm
and what was learned, and it works out one limit per pool.

The SDK enforces and reports. It counts the work in flight in its own process,
admits work up to the limit it was last told, and tells the agent a few times a
second what happened. Admitting a unit of work therefore costs no round trip:
the socket carries a report every 250 ms, not a message per request.

An SDK must **fail open**: if the agent cannot be reached, or goes away, the
service carries on without limits (the Node SDK keeps the last limits for five
seconds first, in case the agent is only restarting). loadline must never be
the reason a service is down.

## Transport

- A Unix stream socket. The path is in `LOADLINE_SOCKET`; `loadline run` sets
  it for the processes it starts.
- Messages are JSON objects, one per line (`\n`), UTF-8, in both directions.
- Every message has a `t` field with its type. Unknown fields are ignored by
  both sides, unknown types too.
- A line longer than 1 MiB closes the connection with an `error`.

The socket is created with mode `600` by default (`--socket-mode`), so only the
user loadline runs as can connect.

## Messages the SDK sends

### `hello`

Optional. Tells the agent who is connecting, for `loadline status`.

```json
{"t":"hello","pid":4242,"runtime":"node 24.1.0"}
```

### `pool`

Declares a pool: one class of work with its own limit, such as the requests of
a server or the messages of one queue. Send it once per pool, before the first
report that mentions the pool. Declaring a pool twice is harmless.

```json
{"t":"pool","name":"orders-queue","profile":"throughput","priority":"low","max":64,"min":1}
```

| Field | | |
|---|---|---|
| `name` | required | 1 to 64 characters out of letters, digits and `-_.:/` |
| `profile` | optional | `latency`, `balanced` or `throughput`. Default: the agent's |
| `priority` | optional | `critical`, `normal` or `low`: which pools back off first under resource pressure. Default `normal` |
| `max` | optional | Target upper bound across processes. Each connected member gets at least one slot, and critical work has extra headroom |
| `min` | optional | Never limit below this |

### `report`

What happened since the previous report. Send one every `report_ms` (see
`welcome`), whether or not anything happened.

```json
{
  "t": "report",
  "pools": {
    "orders-queue": {
      "done": 41,
      "blocked": 3,
      "rejected": 0,
      "inflight": 12,
      "max_inflight": 16,
      "avg_inflight": 13.2,
      "lat": [18.2, 22.9, 17.4]
    }
  },
  "runtime": {"eld_p99_ms": 4.1, "heap_used": 81264640, "heap_limit": 536870912, "cpu": 0.74, "rss": 143982592},
  "gauges": {"queue.depth": 120},
  "pressure": {"db-pool": 0.6}
}
```

Per pool, for the pools this connection has declared. What a report says
about any other pool is ignored:

| Field | |
|---|---|
| `done` | Units of work that finished |
| `blocked` | Units that found the pool full, whether they then waited or were turned away |
| `rejected` | The part of `blocked` that was turned away |
| `inflight` | Work in flight now |
| `max_inflight` | Peak since the last report |
| `avg_inflight` | Time-weighted mean since the last report. Optional; estimated from the other two if absent |
| `lat` | Durations of finished work in milliseconds. A sample is enough: the Node SDK sends at most 256 per report, chosen uniformly |

`runtime` (optional) carries what only the process can know about itself:

| Field | Acted on | |
|---|---|---|
| `eld_p99_ms` | yes | For runtimes with an event loop: how late it runs, 99th percentile, ms |
| `heap_used`, `heap_limit` | yes | Managed heap in use after a full collection, and the size at which the process dies |
| `cpu` | yes | CPUs in use by this process, in cores, all of its threads counted. Lets the agent tell the service's use of a shared machine from everybody else's, and is what a `--cpus` allowance is measured against |
| `rss` | no | Resident memory, bytes |
| `elu`, `gc` | yes | For a runtime that does its work on one thread: the share of the time that thread is not idle (event-loop utilization), and the share of time in garbage collection, `0..1`. `elu` less `gc` is the `main_thread` signal. A runtime whose work is spread over threads sends no `elu`, and its `gc` is only shown |
| `threads` | no | Live threads. Sent by the JVM SDK; the agent does not read it yet |

A runtime sends the fields it has. The JVM SDK, for one, has no event loop to
report on: it sends `heap_used` (what the heap's memory pools held after
their last collection), `heap_limit`, `gc`, `cpu`, `threads`, and `rss` on
Linux. Where a runtime has a limit that the agent has no field for, the SDK
can turn it into a `pressure` of its own, as the JVM SDK does with a thread
count that the service has put a ceiling on.

`gauges` (optional) are numbers to show next to loadline's own in status and
metrics, such as the depth of the queue a consumer reads from. They do not
influence the limit.

`pressure` (optional) is the application's own signal that it is close to a
limit loadline cannot see: a connection pool, a rate limit of a dependency.
Each value is normalised so that `1.0` is "at the limit"; loadline treats it
like its own resource signals and stops raising, then lowers, the limit as it
passes 1. Names follow the same rules as pool names; at most 64 per client.

## Messages the agent sends

### `welcome`

Sent once, when the connection is accepted.

```json
{"t":"welcome","v":1,"report_ms":250,"proxied":["http"],"observe_only":false,"profile":"latency"}
```

| Field | |
|---|---|
| `v` | Protocol version |
| `report_ms` | How often to send `report` |
| `proxied` | Pools that the loadline proxy in front of the service already limits. The SDK must not limit them as well, or every request would be counted twice. It may still declare them |
| `observe_only` | The agent is only measuring. Limits it sends will all be `null` |
| `profile` | The agent's profile, for SDK-side defaults such as how long a request may wait |

### `limits`

Sent when a limit changes. `limit` is the concurrent work this process may
have in flight in that pool; `null` means no limit. When several processes
report on the same pool, each is sent its share.

```json
{"t":"limits","pools":{"orders-queue":{"limit":12}}}
{"t":"limits","pools":{"http":{"limit":null,"enforced_by":"proxy"}}}
```

How to enforce it is the SDK's business, because it depends on the kind of
work: an HTTP server turns the excess away after a short wait (`503` with
`retry-after`), a queue consumer simply stops fetching while its hands are
full.

Work of `critical` priority within a pool (health checks) may exceed the limit
by a tenth, and `low` priority work is admitted only up to four fifths of it;
the Node SDK's `ceiling()` in `lib/pool.js` is the rule the agent's proxy uses
too.

### `error`

Something the SDK asked for was refused: a malformed pool name, too many pools
(256), a line that is too long. The connection stays open unless the line was
too long.

```json
{"t":"error","message":"pool name must be 1 to 64 characters out of letters, digits and -_.:/"}
```

## Compatibility

Within version 1, fields and message types may be added and none will be
removed or change meaning. An SDK ignores what it does not know, and so does
the agent. A change that cannot be made that way will be version 2, announced
by `v` in `welcome`.
