// Sample B: a consumer whose work is computing.
//
// Every event costs a millisecond of CPU on the thread that runs all the
// JavaScript. Between events a worker waits for the next one to arrive, so one
// worker keeps the thread busy a few percent of the time and a few dozen fill
// it. With more than that, nothing is ever waiting: timers fire late, the
// process stops answering anything else, and no more events get through than
// before.
//
// The sample never decides how many events to work on. It starts as many
// workers as it could ever want and asks loadline for a slot before each
// event; loadline keeps the thread busy at most 90% of the time, and moves the
// number of workers when the work gets lighter or heavier.
//
//   node examples/consumers/run.ts cpu            # with live readings
//   node examples/consumers/run.ts cpu --check    # one minute, then a verdict

import loadline from '@loadline/node';
import { Producer, type Event } from './producer.ts';
import { announce, onStop, phases, setting } from './shared.ts';

/** The most the consumer would ever do at once. loadline decides how many are busy. */
const WORKERS = setting('WORKERS', 96);

// The work gets lighter, then heavier again. With half the CPU per event,
// about twice the workers fit in the same thread.
const phase = phases([{ workMs: 1 }, { workMs: 0.5 }, { workMs: 1 }], setting('PHASE_SECONDS', 20));

/** Taking an event is a round trip to the broker, during which the thread is free. */
const producer = new Producer(setting('TAKE_MS', 24));
let handled = 0;
let checksum = 0;
let stopping = false;

/** Computes for `ms` without giving the thread up, as parsing or rendering would. */
function crunch(seed: number, ms: number): number {
  const until = performance.now() + ms;
  let hash = seed;
  while (performance.now() < until) {
    for (let i = 0; i < 256; i++) hash = Math.imul(hash ^ i, 0x01000193);
  }
  return hash;
}

function handle(event: Event): void {
  checksum ^= crunch(event.id, phase().step.workMs);
  handled++;
}

// `latency`: back off as soon as the thread is busy 90% of the time, long
// before it has no time left for anything else.
const pool = loadline.pool('events', { profile: 'latency' });

async function worker(): Promise<void> {
  while (!stopping) {
    // Taking the event happens inside the slot too. An event that was taken
    // and then waits for a slot is already load on the process.
    await pool.run(async () => handle(await producer.take()));
  }
}

loadline.gauge('phase', () => phase().index);
loadline.gauge('work_ms', () => phase().step.workMs);
loadline.gauge('events_total', () => handled);
loadline.gauge('errors_total', 0);

onStop(() => {
  stopping = true;
  loadline.stop();
});

announce(`consuming with up to ${WORKERS} workers, ${phase().step.workMs} ms of CPU per event`);
for (let i = 0; i < WORKERS; i++) void worker();
