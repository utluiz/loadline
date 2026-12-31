'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const { Pool, OverloadedError, ceiling } = require('../lib/pool');
const { sleep } = require('./helpers');

test('admits everything while there is no limit', async () => {
  const pool = new Pool('jobs');
  const results = await Promise.all([1, 2, 3].map((n) => pool.run(async () => n * 2)));
  assert.deepEqual(results, [2, 4, 6]);
  assert.equal(pool.inflight, 0);
  assert.equal(pool.available, Infinity);
});

test('never runs more than the limit at once and serves waiters in order', async () => {
  const pool = new Pool('jobs');
  pool._setLimit(2);
  let running = 0;
  let peak = 0;
  const order = [];
  const work = (n) =>
    pool.run(async () => {
      running++;
      peak = Math.max(peak, running);
      order.push(n);
      await sleep(20);
      running--;
    });
  await Promise.all([1, 2, 3, 4, 5, 6].map(work));
  assert.equal(peak, 2);
  assert.deepEqual(order, [1, 2, 3, 4, 5, 6]);
  assert.equal(pool.inflight, 0);
  assert.equal(pool.waiting, 0);
});

test('a slot is given back when the work throws', async () => {
  const pool = new Pool('jobs');
  pool._setLimit(1);
  await assert.rejects(pool.run(async () => { throw new Error('boom'); }), /boom/);
  assert.equal(pool.inflight, 0);
  assert.equal(await pool.run(() => 'next'), 'next');
});

test('turns work away when asked not to wait, or when the wait runs out', async () => {
  const pool = new Pool('jobs');
  pool._setLimit(1);
  const release = await pool.acquire();
  await assert.rejects(pool.tryRun(() => 1), (error) => {
    assert.ok(error instanceof OverloadedError);
    assert.equal(error.code, 'ELOADLINE_OVERLOADED');
    assert.equal(error.reason, 'full');
    return true;
  });
  await assert.rejects(pool.run(() => 1, { timeout: 20 }), (error) => error.reason === 'timeout');
  assert.equal(pool.waiting, 0);
  release();
  release();
  assert.equal(pool.inflight, 0);
});

test('priorities: critical work may exceed the limit a little, low priority stops short of it', async () => {
  assert.equal(ceiling(10, 'critical'), 11);
  assert.equal(ceiling(10, 'normal'), 10);
  assert.equal(ceiling(10, 'low'), 8);
  assert.equal(ceiling(1, 'low'), 1);
  const pool = new Pool('jobs');
  pool._setLimit(10);
  const held = [];
  for (let i = 0; i < 8; i++) held.push(await pool.acquire());
  await assert.rejects(pool.acquire({ priority: 'low', timeout: 0 }));
  held.push(await pool.acquire());
  held.push(await pool.acquire());
  await assert.rejects(pool.acquire({ timeout: 0 }));
  held.push(await pool.acquire({ priority: 'critical', timeout: 0 }));
  assert.equal(pool.inflight, 11);
  held.forEach((release) => release());
});

test('a raised limit lets waiters in, a lowered one waits for work to finish', async () => {
  const pool = new Pool('jobs');
  const seen = [];
  pool.on('limit', (limit) => seen.push(limit));
  pool._setLimit(1);
  const first = await pool.acquire();
  let second = null;
  pool.acquire().then((release) => { second = release; });
  await sleep(10);
  assert.equal(second, null);
  pool._setLimit(2);
  await sleep(10);
  assert.equal(typeof second, 'function');
  pool._setLimit(1);
  // Two in flight under a limit of one: nothing is interrupted, nothing new starts.
  await assert.rejects(pool.acquire({ timeout: 0 }));
  first();
  await assert.rejects(pool.acquire({ timeout: 0 }));
  second();
  (await pool.acquire({ timeout: 0 }))();
  pool._setLimit(null);
  assert.deepEqual(seen, [1, 2, 1, null]);
});

test('an aborted wait leaves the line without taking a slot', async () => {
  const pool = new Pool('jobs');
  pool._setLimit(1);
  const release = await pool.acquire();
  const controller = new AbortController();
  const waiting = pool.acquire({ signal: controller.signal });
  controller.abort(new Error('stopping'));
  await assert.rejects(waiting, /stopping/);
  assert.equal(pool.waiting, 0);
  release();
  assert.equal(pool.inflight, 0);
});

test('capacity tells a fetch loop how much to fetch, and waits when there is no room', async () => {
  const pool = new Pool('jobs');
  assert.equal(await pool.capacity({ max: 10 }), 10);
  pool._setLimit(3);
  assert.equal(await pool.capacity({ max: 10 }), 3);
  const held = [await pool.acquire(), await pool.acquire(), await pool.acquire()];
  let free = null;
  pool.capacity({ max: 10 }).then((n) => { free = n; });
  await sleep(10);
  assert.equal(free, null);
  held[0]();
  await sleep(10);
  assert.equal(free, 1);
  held[1]();
  held[2]();
});

test('before there is a limit, a fetch loop holds no more than it asked for', async () => {
  const pool = new Pool('jobs');
  const held = [];
  for (let i = 0; i < 4; i++) held.push(await pool.acquire());
  assert.equal(await pool.capacity({ max: 10 }), 6);
  for (let i = 0; i < 6; i++) held.push(await pool.acquire());
  let free = null;
  pool.capacity({ max: 10 }).then((n) => { free = n; });
  await sleep(10);
  assert.equal(free, null, 'an endless source is not emptied into memory');
  held.pop()();
  await sleep(10);
  assert.equal(free, 1);
  // Work that does not go through a fetch loop is still admitted freely.
  assert.equal(pool.available, Infinity);
  for (const release of held) release();
});

test('a fetch loop stays blocked until its own maximum has room', async () => {
  const pool = new Pool('jobs');
  const first = await pool.acquire();
  const second = await pool.acquire();
  const third = await pool.acquire();
  let free = null;
  const room = pool.capacity({ max: 2 }).then((n) => { free = n; });
  third();
  await Promise.resolve();
  assert.equal(free, null);
  second();
  await room;
  assert.equal(free, 1);
  first();
});

test('reports what happened since the last report and starts over', async () => {
  const pool = new Pool('jobs');
  pool._setLimit(2);
  const a = await pool.acquire();
  const b = await pool.acquire();
  await assert.rejects(pool.acquire({ timeout: 0 }));
  await sleep(20);
  a();
  const report = pool._report();
  assert.equal(report.done, 1);
  assert.equal(report.blocked, 1);
  assert.equal(report.rejected, 1);
  assert.equal(report.inflight, 1);
  assert.equal(report.max_inflight, 2);
  assert.ok(report.avg_inflight > 1 && report.avg_inflight <= 2, `avg ${report.avg_inflight}`);
  assert.equal(report.lat.length, 1);
  assert.ok(report.lat[0] >= 15, `latency ${report.lat[0]}`);
  b(false);
  const next = pool._report();
  // Released without a latency: freed, not counted as done.
  assert.deepEqual([next.done, next.blocked, next.rejected, next.inflight, next.max_inflight], [0, 0, 0, 0, 1]);
  assert.deepEqual(next.lat, []);
});

test('work that waits is reported as demand, not as work turned away', async () => {
  const pool = new Pool('jobs');
  pool._setLimit(1);
  const release = await pool.acquire();
  const waiting = pool.acquire();
  release();
  (await waiting)();
  const report = pool._report();
  assert.equal(report.blocked, 1);
  assert.equal(report.rejected, 0);
  assert.equal(report.done, 2);
});
