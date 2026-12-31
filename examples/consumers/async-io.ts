// Sample A: a consumer whose work is waiting.
//
// Every event becomes an HTTP request. A request costs the event loop little,
// so dozens can be in flight at once, but not any number: each reply still
// has to be received and parsed on the one thread that runs all the
// JavaScript. Past that point the loop runs late, every request takes longer,
// and nothing more gets done.
//
// The sample never decides how many events to work on. It starts as many
// workers as it could ever want and asks loadline for a slot before each
// event; loadline finds the number the process can carry and moves it when
// conditions change.
//
//   node examples/consumers/run.ts async            # with live readings
//   node examples/consumers/run.ts async --check    # about a minute, then a verdict

import { fork } from 'node:child_process';
import loadline from '@loadline/node';
import { Producer, type Event } from './producer.ts';
import { announce, onStop, phases, reportFailure, setting } from './shared.ts';
import type { Order } from './upstream.ts';

/** The most the consumer would ever do at once. loadline decides how many are busy. */
const WORKERS = setting('WORKERS', 256);

// The service being called answers quickly, then slowly, then quickly again.
// While it is slow each worker spends longer waiting, so the same event loop
// can keep more of them going.
const phase = phases([{ upstreamMs: 20 }, { upstreamMs: 60 }, { upstreamMs: 20 }], setting('PHASE_SECONDS', 20));

// The service the consumer calls, in a process of its own (see upstream.ts).
const upstream = fork(new URL('./upstream.ts', import.meta.url));
const { port } = await new Promise<{ port: number }>((resolve) => upstream.once('message', resolve));

const producer = new Producer();
let handled = 0;
let failed = 0;
let revenue = 0;
let stopping = false;

async function handle(event: Event): Promise<void> {
  const response = await fetch(`http://127.0.0.1:${port}/orders?delay=${phase().step.upstreamMs}`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(event),
  });
  // About 40 kB of JSON: receiving and parsing it is what an event costs.
  const order = (await response.json()) as Order;
  if (order.id !== event.id) throw new Error(`order ${order.id} in reply to event ${event.id}`);
  for (const line of order.lines) revenue += line.quantity * line.price;
  handled++;
}

// `latency`: back off as soon as the event loop is busy 90% of the time or
// runs 75 ms late, long before it stalls.
const pool = loadline.pool('events', { profile: 'latency' });

async function worker(): Promise<void> {
  while (!stopping) {
    // Taking the event happens inside the slot too. An event that was taken
    // and then waits for a slot is already load on the process.
    await pool
      .run(async () => handle(await producer.take()))
      .catch((error: unknown) => {
        if (stopping) return;
        failed++;
        reportFailure(error);
      });
  }
}

loadline.gauge('phase', () => phase().index);
loadline.gauge('upstream_ms', () => phase().step.upstreamMs);
loadline.gauge('events_total', () => handled);
loadline.gauge('errors_total', () => failed);
loadline.gauge('revenue_total', () => revenue);

onStop(() => {
  stopping = true;
  loadline.stop();
  upstream.kill();
});

announce(`consuming with up to ${WORKERS} workers, one HTTP request per event`);
for (let i = 0; i < WORKERS; i++) void worker();
