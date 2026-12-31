# @loadline/node

Overload protection for Node.js services. loadline finds out how much
concurrent work your process can carry, holds it at that line, and turns the
excess away before it does damage: no more event loops that fall behind until
every request times out, no more `JavaScript heap out of memory` under a
traffic spike.

This package is the Node SDK and the `loadline` binary in one install. For
what loadline is and how it decides, see the
[project README](https://github.com/utluiz/loadline#readme).

```bash
npm install @loadline/node
```

## No code changes

```bash
node --require @loadline/node/register server.js
```

That is all. From then on:

- **Every HTTP server in the process is protected**, whatever framework sits
  on top (Express, Koa, Fastify, Nest, plain `http`). Requests beyond what
  the process can handle wait briefly and are then answered `503` with
  `retry-after`, instead of being accepted and making every request slow.
- **Known queue consumers are paced.** `sqs-consumer` stops asking for
  messages while its hands are full, and asks for no more than it has room
  for.
- **The process reports on itself**: event loop delay, heap after garbage
  collection, CPU. These are what tell loadline that a Node process is in
  trouble while the machine's CPU still reads 12%.

Nothing is limited until there is evidence of trouble, and if loadline itself
has a problem your service runs as if it were not there.

If the service is started with [`loadline run`](https://github.com/utluiz/loadline/blob/main/docs/deployment.md),
you do not even need the flag: loadline loads this package into the service
when it finds it in `node_modules`.

## In code

For services that would rather be explicit, or that have work the preload
cannot recognise.

```js
const loadline = require('@loadline/node');

loadline.start();
```

### HTTP

```js
app.use(loadline.express());          // Express, Connect, Nest
app.use(loadline.koa());              // Koa
loadline.instrumentHttp();            // or: every server in the process
```

```js
app.use(
  loadline.express({
    profile: 'latency',               // how strict to be: latency | balanced | throughput
    healthPaths: ['/healthz'],        // replaces User-Agent detection
    queueTimeout: 100,                // ms a request may wait for a slot
    priority: (req) => (req.path.startsWith('/batch') ? 'low' : undefined),
  }),
);
```

### Consumers

Wrap the function that handles a message. While the process is at its limit,
calls wait, and a consumer that is waiting stops fetching:

```js
const handle = loadline.consumer(async (message) => {
  await process(message);
});

queue.on('message', handle);
```

Each kind of work can have its own pool, with its own limit, profile and
priority. Under resource pressure, low-priority pools give way first:

```js
const emails = loadline.consumer(sendEmail, { pool: 'emails', poolPriority: 'low' });
const orders = loadline.consumer(handleOrder, { pool: 'orders', poolPriority: 'critical' });
```

For a loop that fetches work, ask how much there is room for before fetching.
Work that is fetched and then left waiting in memory is the usual way a slow
consumer becomes an overloaded one. Until loadline has set a limit, `max` is
also the most the loop has in flight, so a queue that never runs dry is not
emptied into the process in its first second:

```js
const pool = loadline.pool('jobs', { profile: 'throughput' });

for (;;) {
  const room = await pool.capacity({ max: 10 });   // waits until there is some
  const jobs = await queue.receive(room);
  for (const job of jobs) pool.run(() => handle(job)).catch(report);
}
```

Two complete consumers, one that waits on HTTP requests and one that
computes, with a runner that shows what loadline measures and decides while
they run, are in
[`examples/consumers`](https://github.com/utluiz/loadline/tree/main/examples/consumers).

### Anything else

```js
const pool = loadline.pool('thumbnails');

await pool.run(() => render(image));                  // waits for a slot
await pool.run(() => render(image), { timeout: 200 }); // or gives up: OverloadedError
await pool.tryRun(() => render(image));               // only if a slot is free now

const release = await pool.acquire();                 // by hand
try { await render(image); } finally { release(); }
```

A call that is turned away rejects with an `OverloadedError`
(`error.code === 'ELOADLINE_OVERLOADED'`).

### Telling loadline what it cannot see

```js
// Shown next to loadline's own numbers in status and metrics.
loadline.gauge('queue.depth', () => queue.length);

// A limit of your own, where 1 means "at the limit". loadline stops raising
// concurrency as it approaches 1 and lowers it beyond.
loadline.pressure('db-pool', () => db.pool.used / db.pool.size);
```

## What you see

```bash
npx loadline status
```

```
orders (run mode, latency profile)  up 0m16s  load factor 2.3
node: 12.0 cpus, cpu 62%, memory 73%  pressure 0.8 (main_thread)

POOL  LIMIT  IN FLIGHT  USED  PHASE   LATENCY  BASELINE  RATE/s  PEAK/s  SHED/s  BY
http  11     11         93%   steady  37.9ms   26.6ms    286     289     451     proxy
```

`loadline.status()` returns the SDK's own view (connected or not, the limit
and work in flight per pool) for health endpoints and tests.

## How it behaves

- **Limits are enforced in the process.** Admitting a request is a counter
  comparison. The SDK reports to the agent four times a second and is told
  when a limit changes; no request waits on a round trip.
- **It fails open.** If the agent cannot be started or goes away, limits are
  kept for five seconds (it may be restarting) and then dropped. An exception
  inside loadline's instrumentation never reaches your code.
- **One agent per machine or container is enough.** Without `loadline run`,
  the first process to call `start()` starts an agent (the binary ships in
  this package), and processes it forks share it. The agent stops when that
  process exits.
- **Behind `loadline run --listen`**, HTTP is limited by loadline's proxy in
  front of the process, and the SDK does not limit it a second time. It still
  reports the runtime's readings and limits consumers.
- **Server-sent event streams** give their slot back once the stream has
  started. WebSocket upgrades are not limited by the SDK.

## Options

`loadline.start(options)`:

| Option | Default | |
|---|---|---|
| `socket` | `LOADLINE_SOCKET` | Unix socket of the agent |
| `spawn` | `true` | Start an agent when there is none |
| `profile` | `balanced` | For an agent this SDK starts |
| `name` | | Service name in metrics, for an agent this SDK starts |
| `runtime` | `true` | Report event loop, heap and CPU readings |
| `holdMs` | `5000` | How long limits are kept after the agent goes away |
| `debug` | `false` | Log connection events to stderr (also `NODE_DEBUG=loadline`) |

Environment: `LOADLINE_DISABLED=1` turns the SDK into a no-op,
`LOADLINE_HTTP=off` and `LOADLINE_CONSUMERS=off` switch off the two automatic
parts of the preload, `LOADLINE_BIN` points at a `loadline` binary of your
own.

The agent this SDK starts serves its status on `127.0.0.1:9191`. Two services
on one machine that each start an agent should each be given a port
(`LOADLINE_ADMIN=127.0.0.1:9192`) or share one agent (`LOADLINE_SOCKET`).

## Requirements

- Node.js 18 or later. Heap readings are exact from 18.15.
- Linux (x64, arm64, glibc or musl) and macOS (arm64, x64). The binary is a
  static executable delivered as an optional dependency for your platform;
  nothing is compiled and no script runs at install time. On another platform
  the package installs and does nothing.
- CommonJS and ES modules: `import loadline from '@loadline/node'`.
  TypeScript types are included.

## Links

- [How loadline works](https://github.com/utluiz/loadline/blob/main/docs/how-it-works.md)
- [Configuration](https://github.com/utluiz/loadline/blob/main/docs/configuration.md)
- [What it does not do](https://github.com/utluiz/loadline/blob/main/docs/limitations.md)
- [Changelog](https://github.com/utluiz/loadline/blob/main/CHANGELOG.md)
- [Security policy](https://github.com/utluiz/loadline/blob/main/SECURITY.md)

MIT.
