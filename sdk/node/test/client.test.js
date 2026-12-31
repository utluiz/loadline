'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const { Loadline } = require('../lib/core');
const { until, fakeAgent, sleep } = require('./helpers');

function sdk(t, agent, options = {}) {
  const loadline = new Loadline({ socket: agent.socketPath, spawn: false, reportMs: 20, holdMs: 100, ...options });
  t.after(() => loadline.stop());
  return loadline;
}

test('introduces itself, declares its pools and applies the limits it is sent', async (t) => {
  const agent = fakeAgent(t, (socket) => {
    socket.write(JSON.stringify({ t: 'welcome', v: 1, report_ms: 20, proxied: [], observe_only: false, profile: 'latency' }) + '\n');
  });
  await agent.listen();
  const loadline = sdk(t, agent);
  const pool = loadline.pool('orders', { profile: 'throughput', max: 50 });
  await until(() => agent.of('pool').length === 1, 2000, 'pool declaration');
  const hello = agent.of('hello')[0];
  assert.equal(hello.pid, process.pid);
  assert.match(hello.runtime, /^node \d+/);
  assert.deepEqual(agent.of('pool')[0], { t: 'pool', name: 'orders', profile: 'throughput', max: 50 });
  assert.equal(loadline.profile(), 'latency');

  assert.equal(pool.limit, null);
  agent.send({ t: 'limits', pools: { orders: { limit: 3 }, unknown: { limit: 1 } } });
  await until(() => pool.limit === 3, 2000, 'limit');
  agent.send({ t: 'limits', pools: { orders: { limit: null } } });
  await until(() => pool.limit === null, 2000, 'limit removed');
  assert.deepEqual(loadline.status().pools, [{ name: 'orders', limit: null, inflight: 0, waiting: 0, enforcedBy: 'sdk' }]);
});

test('reports work, runtime health, gauges and custom pressure', async (t) => {
  const agent = fakeAgent(t);
  await agent.listen();
  const loadline = sdk(t, agent);
  const pool = loadline.pool('orders');
  loadline.gauge('queue.depth', () => 42);
  loadline.gauge('broken', () => { throw new Error('no'); });
  loadline.pressure('db.pool', 0.5);
  await pool.run(() => sleep(5));
  const report = await until(() => agent.of('report').find((r) => r.pools.orders && r.pools.orders.done === 1), 2000, 'report');
  assert.equal(report.pools.orders.lat.length, 1);
  assert.deepEqual(report.gauges, { 'queue.depth': 42 });
  assert.deepEqual(report.pressure, { 'db.pool': 0.5 });
  const { runtime } = report;
  assert.ok(runtime.eld_p99_ms >= 0);
  assert.ok(runtime.elu >= 0 && runtime.elu <= 1);
  assert.ok(runtime.heap_used > 0 && runtime.heap_used < runtime.heap_limit);
  assert.ok(runtime.rss > 0);
  assert.ok(runtime.gc >= 0 && runtime.gc <= 1);
});

test('does not limit work that the proxy in front already limits', async (t) => {
  const agent = fakeAgent(t, (socket) => {
    socket.write(JSON.stringify({ t: 'welcome', v: 1, report_ms: 20, proxied: ['http'] }) + '\n');
  });
  await agent.listen();
  const loadline = sdk(t, agent);
  const early = loadline.pool('http');
  await until(() => early.enforcedBy === 'proxy', 2000, 'proxied pool');
  agent.send({ t: 'limits', pools: { http: { limit: 1 } } });
  await sleep(30);
  assert.equal(early.limit, null);
  // Nothing is reported for it either: the proxy counts that work itself.
  await until(() => agent.of('report').length > 0, 2000, 'report');
  assert.deepEqual(agent.of('report').at(-1).pools, {});
});

test('keeps limits through a short absence of the agent, drops them after a long one, and comes back', async (t) => {
  const agent = fakeAgent(t);
  await agent.listen();
  const loadline = sdk(t, agent, { holdMs: 150 });
  const pool = loadline.pool('orders');
  await until(() => agent.of('pool').length === 1, 2000, 'pool declaration');
  agent.send({ t: 'limits', pools: { orders: { limit: 2 } } });
  await until(() => pool.limit === 2, 2000, 'limit');

  await agent.close();
  await until(() => !loadline.connected, 2000, 'disconnect');
  assert.equal(pool.limit, 2);
  await until(() => pool.limit === null, 2000, 'limit dropped');

  agent.received.length = 0;
  await agent.listen();
  await until(() => agent.of('pool').length === 1, 6000, 'pool declared again');
  assert.equal(loadline.connected, true);
});

test('does nothing without an agent, and nothing when disabled', async (t) => {
  const idle = new Loadline({ spawn: false });
  t.after(() => idle.stop());
  const before = process.env.LOADLINE_SOCKET;
  delete process.env.LOADLINE_SOCKET;
  t.after(() => { if (before !== undefined) process.env.LOADLINE_SOCKET = before; });
  const pool = idle.pool('orders');
  assert.equal(await pool.run(() => 'done'), 'done');
  assert.equal(idle.status().connected, false);
  assert.equal(idle.client, null);
});
