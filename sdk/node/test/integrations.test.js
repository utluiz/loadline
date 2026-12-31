'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { createRequire } = require('node:module');
const { Loadline } = require('../lib/core');
const { sleep, tempDir } = require('./helpers');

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

test('a wrapped handler never runs more than its pool allows', async (t) => {
  const loadline = instance(t);
  let running = 0;
  let peak = 0;
  const handle = loadline.consumer(async (message) => {
    running++;
    peak = Math.max(peak, running);
    await sleep(15);
    running--;
    return message.id;
  }, { pool: 'orders' });
  assert.equal(handle.pool, loadline.pool('orders'));
  handle.pool._setLimit(3);
  const ids = await Promise.all(Array.from({ length: 10 }, (_, id) => handle({ id })));
  assert.deepEqual(ids, [0, 1, 2, 3, 4, 5, 6, 7, 8, 9]);
  assert.equal(peak, 3);
});

test('a fetch loop asks the pool how much to fetch', async (t) => {
  const loadline = instance(t);
  const pool = loadline.pool('stream');
  pool._setLimit(4);
  const queue = Array.from({ length: 20 }, (_, i) => i);
  const batches = [];
  let peak = 0;
  const work = [];
  while (queue.length > 0) {
    const n = await pool.capacity({ max: 10 });
    const batch = queue.splice(0, n);
    batches.push(batch.length);
    for (const item of batch) {
      work.push(pool.run(async () => {
        peak = Math.max(peak, pool.inflight);
        await sleep(10);
        return item;
      }));
    }
  }
  await Promise.all(work);
  assert.equal(peak, 4);
  assert.ok(batches.every((size) => size <= 4), `${batches}`);
});

// A stand-in with the shape of sqs-consumer: a `Consumer` class with a static
// `create`, exported through a getter as its CommonJS build does, that keeps
// its options on the instance, awaits `preReceiveMessageCallback` before
// reading `batchSize` for each poll, and handles a batch concurrently.
const STAND_IN = `
'use strict';
class Consumer {
  constructor(options) {
    if (!options.queueUrl) throw new Error('Missing SQS consumer option [ queueUrl ].');
    this.queueUrl = options.queueUrl;
    this.handleMessage = options.handleMessage;
    this.handleMessageBatch = options.handleMessageBatch;
    this.preReceiveMessageCallback = options.preReceiveMessageCallback;
    this.batchSize = options.batchSize || 1;
    this.stopped = true;
    this.fetched = [];
  }
  static create(options) {
    return new Consumer(options);
  }
  start() {
    this.stopped = false;
  }
  async poll(queue) {
    if (this.preReceiveMessageCallback) await this.preReceiveMessageCallback();
    const messages = queue.splice(0, this.batchSize);
    this.fetched.push(messages.length);
    if (this.handleMessageBatch) return this.handleMessageBatch(messages);
    return Promise.all(messages.map((message) => this.handleMessage(message)));
  }
}
Object.defineProperty(exports, '__esModule', { value: true });
Object.defineProperty(exports, 'Consumer', { enumerable: true, get: () => Consumer });
`;

function standIn(t) {
  const dir = tempDir(t);
  const pkg = path.join(dir, 'node_modules', 'sqs-consumer');
  fs.mkdirSync(pkg, { recursive: true });
  fs.writeFileSync(path.join(pkg, 'index.js'), STAND_IN);
  fs.writeFileSync(path.join(pkg, 'package.json'), '{"name":"sqs-consumer","main":"index.js"}');
  return createRequire(path.join(dir, 'app.js'));
}

const queueUrl = 'https://sqs.eu-west-1.amazonaws.com/123456789012/orders';

test('a library with the shape of sqs-consumer is limited without any code change', async (t) => {
  const loadline = instance(t);
  loadline.instrumentConsumers();
  const { Consumer } = standIn(t)('sqs-consumer');

  let running = 0;
  let peak = 0;
  const handleMessage = async () => {
    running++;
    peak = Math.max(peak, running);
    await sleep(15);
    running--;
  };
  let before = 0;
  const created = Consumer.create({ queueUrl, handleMessage, batchSize: 10, preReceiveMessageCallback: async () => { before++; } });
  const constructed = new Consumer({ queueUrl, handleMessage, batchSize: 10 });
  created.start();
  constructed.start();
  created.start();

  const pool = loadline.pool('sqs:orders');
  assert.equal(pool.options.profile, 'throughput');
  pool._setLimit(4);
  const queue = Array.from({ length: 30 }, (_, id) => ({ id }));
  // Both consumers of the queue share its pool.
  const drain = async (consumer) => {
    while (queue.length > 0) await consumer.poll(queue);
  };
  await Promise.all([drain(created), drain(constructed)]);
  assert.equal(peak, 4);
  assert.equal(pool._report().done, 30);
  // Never more fetched than there was room to work on.
  assert.ok([...created.fetched, ...constructed.fetched].every((n) => n <= 4), `${created.fetched} / ${constructed.fetched}`);
  // The service's own callback still runs, and its batch size is restored
  // when the limit goes away.
  assert.equal(before, created.fetched.length);
  pool._setLimit(null);
  queue.push(...Array.from({ length: 10 }, (_, id) => ({ id })));
  await created.poll(queue);
  assert.equal(created.fetched.at(-1), 10);
});

test('a batch handler counts as one piece of work', async (t) => {
  const loadline = instance(t);
  loadline.instrumentConsumers();
  const { Consumer } = standIn(t)('sqs-consumer');
  const consumer = Consumer.create({
    queueUrl: 'https://sqs.eu-west-1.amazonaws.com/123456789012/batches',
    batchSize: 5,
    handleMessageBatch: async (messages) => messages.length,
  });
  consumer.start();
  const pool = loadline.pool('sqs:batches');
  pool._setLimit(1);
  const queue = Array.from({ length: 5 }, (_, id) => ({ id }));
  assert.equal(await consumer.poll(queue), 5);
  assert.equal(pool._report().done, 1);
});
