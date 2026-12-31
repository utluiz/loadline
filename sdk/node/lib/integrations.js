'use strict';

// Consumers of queues and streams. There is no single standard for them, so
// there is one wrapper that fits any handler and, on top of it, automatic
// support for libraries whose shape is known.

const fs = require('node:fs');
const Module = require('node:module');
const path = require('node:path');
const { pathToFileURL } = require('node:url');

const kWrapped = Symbol.for('loadline.wrapped');
const kLimited = Symbol.for('loadline.limited');

/**
 * Wraps a message handler so that every call runs in a slot of a pool. A
 * call that finds the pool full waits, which is how a consumer slows down:
 * it stops asking for more while its hands are full.
 */
function consumer(loadline, handler, options = {}) {
  if (typeof handler !== 'function') throw new TypeError('loadline.consumer: handler must be a function');
  const pool =
    options.pool && typeof options.pool === 'object'
      ? options.pool
      : loadline.pool(options.pool || 'consumer', {
          profile: options.profile || 'throughput',
          priority: options.poolPriority,
          max: options.max,
          min: options.min,
        });
  const wrapped = function (...args) {
    return pool.run(() => handler.apply(this, args), { priority: options.priority, signal: options.signal });
  };
  wrapped.pool = pool;
  return wrapped;
}

// -- automatic support, applied when the library is loaded -------------------

const patches = new Map();
const patched = new WeakSet();
let hooked = false;

/** Calls `patch(exports)` the first time `name` is loaded with `require`. */
function onRequire(name, patch) {
  patches.set(name, patch);
  if (hooked) return;
  hooked = true;
  const load = Module._load;
  Module._load = function (request) {
    const exports = load.apply(this, arguments);
    const patch = patches.get(request);
    if (patch && exports && (typeof exports === 'object' || typeof exports === 'function') && !patched.has(exports)) {
      patched.add(exports);
      try {
        patch(exports);
      } catch {
        // Instrumentation never breaks the service.
      }
    }
    return exports;
  };
}

function queueName(url) {
  const text = String(url || '');
  const name = text.slice(text.lastIndexOf('/') + 1);
  return name || 'queue';
}

/**
 * sqs-consumer: each queue gets a pool named `sqs:<queue>`.
 *
 * Two things are done, both when a consumer is started. Its handler runs in
 * a slot of the pool. And before every poll it waits for a free slot and
 * asks SQS for no more messages than there is room for: a message fetched
 * and left waiting in memory runs down its visibility timeout, comes back as
 * a duplicate, and turns a slow consumer into an overloaded one.
 */
function patchSqsConsumer(loadline, exports) {
  const Consumer = exports && exports.Consumer;
  const proto = Consumer && Consumer.prototype;
  if (!proto || typeof proto.start !== 'function' || Object.prototype.hasOwnProperty.call(proto, kWrapped)) return false;
  const start = proto.start;
  proto[kWrapped] = true;
  proto.start = function (...args) {
    try {
      limitSqsConsumer(loadline, this);
    } catch {
      // Instrumentation never breaks the service.
    }
    return start.apply(this, args);
  };
  return true;
}

function limitSqsConsumer(loadline, consumer) {
  if (consumer[kLimited]) return;
  consumer[kLimited] = true;
  const pool = loadline.pool(`sqs:${queueName(consumer.queueUrl)}`, { profile: 'throughput' });
  const batches = typeof consumer.handleMessageBatch === 'function';
  for (const key of ['handleMessage', 'handleMessageBatch']) {
    const handler = consumer[key];
    if (typeof handler === 'function') {
      consumer[key] = function (...args) {
        return pool.run(() => handler.apply(this, args));
      };
    }
  }
  // The size the service asked for, and the size last set here. A difference
  // between that and what the consumer holds means the service changed it.
  let configured = consumer.batchSize;
  let applied = configured;
  const before = consumer.preReceiveMessageCallback;
  consumer.preReceiveMessageCallback = async function (...args) {
    if (consumer.batchSize !== applied) configured = consumer.batchSize;
    const sized = !batches && Number.isInteger(configured) && configured > 0;
    const room = await pool.capacity({ max: sized ? configured : 1 });
    if (sized) {
      applied = Math.max(1, Math.min(configured, room));
      consumer.batchSize = applied;
    }
    if (typeof before === 'function') return before.apply(this, args);
    return undefined;
  };
}

/** Whether the service's entry point is an ES module. */
function esmEntry() {
  const entry = process.argv[1];
  if (!entry) return false;
  if (/\.m[jt]s$/.test(entry)) return true;
  if (/\.c[jt]s$/.test(entry)) return false;
  let dir = path.dirname(path.resolve(entry));
  for (;;) {
    try {
      return JSON.parse(fs.readFileSync(path.join(dir, 'package.json'), 'utf8')).type === 'module';
    } catch {
      const up = path.dirname(dir);
      if (up === dir) return false;
      dir = up;
    }
  }
}

/**
 * `import` does not go through `require`, and a package may ship a separate
 * build for it. Loads that build, the same module instance the service will
 * get, and patches it.
 *
 * Where Node can `require` an ES module (22.12 and later) this is done
 * before the service's first line runs. On older versions the build is
 * loaded asynchronously and a consumer started at the top of the entry module
 * can get ahead of the patch; there, wrap the handler with
 * `loadline.consumer()` instead.
 */
function patchEsmBuild(name, patch) {
  let entry;
  try {
    const resolved = Module.createRequire(path.join(process.cwd(), 'index.js')).resolve(name);
    let dir = path.dirname(resolved);
    let pkg = null;
    for (;;) {
      try {
        const candidate = JSON.parse(fs.readFileSync(path.join(dir, 'package.json'), 'utf8'));
        if (candidate.name === name) {
          pkg = candidate;
          break;
        }
      } catch {
        // No package.json here.
      }
      const up = path.dirname(dir);
      if (up === dir) return;
      dir = up;
    }
    const target = pkg.exports && pkg.exports['.'] && pkg.exports['.'].import;
    const file = typeof target === 'string' ? target : target && target.default;
    if (!file) return;
    entry = path.join(dir, file);
  } catch {
    return;
  }
  if (process.features && process.features.require_module) {
    try {
      patch(require(entry));
      return;
    } catch {
      // Not loadable synchronously (top-level await). Try the other way.
    }
  }
  import(pathToFileURL(entry).href).then(patch, () => {});
}

/** Turns on automatic support for the consumer libraries loadline knows. */
function instrumentConsumers(loadline) {
  const patch = (exports) => patchSqsConsumer(loadline, exports);
  onRequire('sqs-consumer', patch);
  if (esmEntry()) patchEsmBuild('sqs-consumer', patch);
}

module.exports = { consumer, instrumentConsumers, patchSqsConsumer, onRequire };
