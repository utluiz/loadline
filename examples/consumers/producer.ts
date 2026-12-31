// A source that never runs dry, like a queue whose producers outpace its
// consumers: however fast events are taken, there is always another one.
// Nothing is buffered here, so the only work in the process is the work the
// consumer chose to take.

import { setImmediate as nextTurn, setTimeout as sleep } from 'node:timers/promises';

export interface Event {
  id: number;
  createdAt: number;
  payload: string;
}

const PAYLOAD = 'x'.repeat(256);

export class Producer {
  /** Events handed out so far. */
  taken = 0;
  /** What taking one event costs, ms: the round trip to a broker. */
  latencyMs: number;

  constructor(latencyMs = 0) {
    this.latencyMs = latencyMs;
  }

  /** The next event. Always gives the event loop a turn first. */
  async take(): Promise<Event> {
    if (this.latencyMs > 0) await sleep(this.latencyMs);
    else await nextTurn();
    return { id: this.taken++, createdAt: Date.now(), payload: PAYLOAD };
  }
}
