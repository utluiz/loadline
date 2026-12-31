'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const http = require('node:http');
const { Loadline } = require('../lib/core');
const { sleep, until } = require('./helpers');

function instance(t) {
  const before = process.env.LOADLINE_SOCKET;
  delete process.env.LOADLINE_SOCKET;
  const loadline = new Loadline({ spawn: false });
  t.after(() => {
    loadline.stop();
    if (before !== undefined) process.env.LOADLINE_SOCKET = before;
  });
  return loadline;
}

function listen(t, handler) {
  return new Promise((resolve) => {
    const server = http.createServer(handler);
    t.after(() => new Promise((done) => { server.closeAllConnections(); server.close(done); }));
    server.listen(0, '127.0.0.1', () => resolve(`http://127.0.0.1:${server.address().port}`));
  });
}

const slow = (ms) => (req, res) => setTimeout(() => res.end('ok'), ms);

async function statuses(url, n, init) {
  const responses = await Promise.all(Array.from({ length: n }, () => fetch(url, init)));
  await Promise.all(responses.map((r) => r.text()));
  return responses;
}

test('gates every server of the process without touching the handler', async (t) => {
  const loadline = instance(t);
  const pool = loadline.instrumentHttp({ queueTimeout: 0 });
  const url = await listen(t, slow(100));

  // No limit yet: everything passes and is measured.
  assert.deepEqual((await statuses(url, 5)).map((r) => r.status), [200, 200, 200, 200, 200]);
  const report = pool._report();
  assert.equal(report.done, 5);
  assert.equal(report.max_inflight, 5);
  assert.ok(report.lat.every((ms) => ms >= 90), `${report.lat}`);

  pool._setLimit(2);
  const responses = await statuses(url, 6);
  const shed = responses.filter((r) => r.status === 503);
  assert.equal(responses.filter((r) => r.status === 200).length, 2);
  assert.equal(shed.length, 4);
  assert.equal(shed[0].headers.get('x-loadline'), 'shed');
  assert.equal(shed[0].headers.get('retry-after'), '1');
  assert.equal(pool.inflight, 0);
  const after = pool._report();
  assert.deepEqual([after.done, after.blocked, after.rejected], [2, 4, 4]);
});

test('a short wait rides out a burst', async (t) => {
  const loadline = instance(t);
  const pool = loadline.instrumentHttp({ queueTimeout: 2000 });
  pool._setLimit(4);
  const url = await listen(t, slow(40));
  const responses = await statuses(url, 6);
  assert.ok(responses.every((r) => r.status === 200));
  const report = pool._report();
  assert.deepEqual([report.done, report.blocked, report.rejected, report.max_inflight], [6, 2, 0, 4]);
});

test('health checks get through when the server is full', async (t) => {
  const loadline = instance(t);
  const pool = loadline.instrumentHttp({ queueTimeout: 0, healthPaths: ['/healthz'] });
  pool._setLimit(2);
  const url = await listen(t, slow(150));
  const busy = statuses(url, 2);
  await until(() => pool.inflight === 2, 2000, 'two in flight');
  assert.equal((await statuses(url, 1))[0].status, 503);
  const probe = { headers: { 'user-agent': 'kube-probe/1.33' } };
  assert.equal((await statuses(url, 1, probe))[0].status, 503);
  assert.equal((await statuses(`${url}/healthz?deep=1`, 1))[0].status, 200);
  await busy;
});

test('an event stream gives its slot back once it has started', async (t) => {
  const loadline = instance(t);
  const pool = loadline.instrumentHttp({ queueTimeout: 0 });
  pool._setLimit(1);
  const url = await listen(t, (req, res) => {
    if (req.url === '/events') {
      res.writeHead(200, { 'Content-Type': 'text/event-stream' });
      res.write('data: hello\n\n');
      return;
    }
    res.end('ok');
  });
  const controller = new AbortController();
  const stream = await fetch(`${url}/events`, { signal: controller.signal });
  assert.equal(stream.status, 200);
  assert.equal(pool.inflight, 0);
  assert.equal((await statuses(url, 1))[0].status, 200);
  controller.abort();
});

test('a client that goes away frees its slot without counting as completed work', async (t) => {
  const loadline = instance(t);
  const pool = loadline.instrumentHttp({ queueTimeout: 0 });
  pool._setLimit(1);
  const url = await listen(t, () => {});
  const controller = new AbortController();
  const hanging = fetch(url, { signal: controller.signal }).catch(() => {});
  await until(() => pool.inflight === 1, 2000, 'in flight');
  controller.abort();
  await hanging;
  await until(() => pool.inflight === 0, 2000, 'slot freed');
  assert.equal(pool._report().done, 0);
});

test('leaves requests alone when a loadline proxy in front already limits them', async (t) => {
  const loadline = instance(t);
  const pool = loadline.instrumentHttp({ queueTimeout: 0 });
  pool._setLimit(null, 'proxy');
  const url = await listen(t, slow(20));
  assert.ok((await statuses(url, 5)).every((r) => r.status === 200));
  assert.equal(pool._report().done, 0);
});

test('express-style middleware gates requests and is not applied twice', async (t) => {
  const loadline = instance(t);
  const middleware = loadline.express({ queueTimeout: 0, pool: 'api' });
  const pool = loadline.pool('api');
  pool._setLimit(1);
  const handle = slow(80);
  // Applied twice, as when the preload and the middleware are both in use.
  const url = await listen(t, (req, res) => middleware(req, res, () => middleware(req, res, () => handle(req, res))));
  const responses = await statuses(url, 3);
  assert.deepEqual(responses.map((r) => r.status).sort(), [200, 503, 503]);
  assert.equal(pool._report().done, 1);
});

test('Koa releases the slot if a queued response has already closed', async (t) => {
  const loadline = instance(t);
  const middleware = loadline.koa({ queueTimeout: 1000 });
  const pool = loadline.pool('http');
  pool._setLimit(1);
  const release = await pool.acquire();
  const res = new http.ServerResponse({ method: 'GET' });
  const pending = middleware({ req: { headers: {} }, res }, () => assert.fail('client gone'));
  res.destroy();
  release();
  await pending;
  assert.equal(pool.inflight, 0);
});

test('koa-style middleware answers for the framework when the server is full', async (t) => {
  const loadline = instance(t);
  const middleware = loadline.koa({ queueTimeout: 0, pool: 'koa' });
  const pool = loadline.pool('koa');
  pool._setLimit(1);
  // The part of Koa the middleware relies on.
  const url = await listen(t, async (req, res) => {
    const ctx = {
      req,
      res,
      status: 404,
      body: null,
      set: (name, value) => res.setHeader(name, value),
    };
    await middleware(ctx, async () => {
      await sleep(80);
      ctx.status = 200;
      ctx.body = 'ok';
    });
    res.statusCode = ctx.status;
    res.end(ctx.body);
  });
  const responses = await statuses(url, 3);
  assert.deepEqual(responses.map((r) => r.status).sort(), [200, 503, 503]);
  assert.equal(responses.find((r) => r.status === 503).headers.get('x-loadline'), 'shed');
  await until(() => pool.inflight === 0, 2000, 'slots freed');
});
