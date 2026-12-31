'use strict';

// Admission control for HTTP servers in this process, for services that do
// not have the loadline proxy in front of them.
//
// Every HTTP framework for Node ends up handling the `request` event of an
// `http.Server`. Gating that event covers Express, Koa, Fastify, Nest and
// plain `http.createServer` alike, without knowing any of them.

const { performance } = require('node:perf_hooks');

const kOriginal = Symbol.for('loadline.http.emit');
const kTracked = Symbol.for('loadline.http.tracked');

/** Health checkers. They are admitted ahead of other traffic. */
const PROBES = ['ELB-HealthChecker', 'kube-probe', 'GoogleHC'];
/** How long a request may wait for a slot, by profile, ms. */
const QUEUE_MS = { latency: 100, balanced: 500, throughput: 5000 };

/** The instance whose pool gates HTTP servers, if any. */
let active = null;

function context(loadline, options = {}) {
  const pool = loadline.pool(options.pool || 'http', {
    profile: options.profile,
    max: options.max,
    min: options.min,
  });
  return { loadline, pool, options };
}

function queueTimeout(ctx) {
  if (ctx.options.queueTimeout !== undefined) return ctx.options.queueTimeout;
  return QUEUE_MS[ctx.loadline.profile(ctx.options.profile)] ?? QUEUE_MS.balanced;
}

function classify(req, options) {
  if (options.priority) {
    const chosen = options.priority(req);
    if (chosen) return chosen;
  }
  if (!options.healthPaths?.length) {
    const agent = req.headers['user-agent'] || '';
    if (PROBES.some((probe) => agent.startsWith(probe))) return 'critical';
  } else {
    const url = req.url || '';
    const query = url.indexOf('?');
    if (options.healthPaths.includes(query < 0 ? url : url.slice(0, query))) return 'critical';
  }
  return 'normal';
}

function isEventStream(res, args) {
  const declared = res.getHeader('content-type');
  if (typeof declared === 'string') return declared.startsWith('text/event-stream');
  // Headers given straight to `writeHead` are not visible through `getHeader`.
  const headers = args[args.length - 1];
  if (!headers || typeof headers !== 'object') return false;
  const flat = Array.isArray(headers) ? headers.flat() : Object.entries(headers).flat();
  for (let i = 0; i + 1 < flat.length; i += 2) {
    if (String(flat[i]).toLowerCase() === 'content-type') {
      return String(flat[i + 1]).startsWith('text/event-stream');
    }
  }
  return false;
}

/** Holds the slot until the response is done, and records how long it took. */
function track(pool, res) {
  const start = performance.now();
  let done = false;
  const finish = (record) => {
    if (done) return;
    done = true;
    pool._leave(start, record);
  };
  res.once('finish', () => finish(true));
  // Closed before it finished: the client went away. That frees the slot but
  // says nothing about how long the work takes.
  res.once('close', () => finish(res.writableFinished === true));
  // An event stream stays open for as long as the client listens. Its slot
  // is given back once the stream has started.
  const writeHead = res.writeHead;
  res.writeHead = function (...args) {
    const out = writeHead.apply(this, args);
    if (!done && isEventStream(this, args)) finish(true);
    return out;
  };
}

function shed(res, options) {
  if (res.headersSent || res.destroyed) return;
  res.statusCode = options.shedStatus || 503;
  res.setHeader('retry-after', '1');
  res.setHeader('x-loadline', 'shed');
  res.setHeader('content-type', 'text/plain');
  res.end('overloaded, retry shortly\n');
}

/** Lets the request through now, later, or not at all. */
function gate(ctx, req, res, proceed) {
  const { pool, options } = ctx;
  if (req[kTracked] || pool.enforcedBy === 'proxy') return proceed();
  req[kTracked] = true;
  const admitted = pool._enterOrWait(classify(req, options), queueTimeout(ctx));
  if (admitted === true) {
    track(pool, res);
    return proceed();
  }
  admitted.then((outcome) => {
    if (outcome !== true) return shed(res, options);
    if (res.destroyed) return pool._leave(performance.now(), false);
    track(pool, res);
    proceed();
  });
  return true;
}

/** Gates every HTTP and HTTPS server of this process. */
function install(loadline, options = {}) {
  active = context(loadline, options);
  for (const name of ['node:http', 'node:https']) {
    const proto = require(name).Server.prototype;
    if (proto[kOriginal]) continue;
    const original = proto.emit;
    proto[kOriginal] = original;
    proto.emit = function emit(event, req, res) {
      if (event !== 'request' || active === null) return original.apply(this, arguments);
      return gate(active, req, res, () => original.apply(this, arguments));
    };
  }
  return active.pool;
}

function uninstall(loadline) {
  if (active && active.loadline === loadline) active = null;
}

/** `app.use(loadline.express())`, for services that do not preload the SDK. */
function express(loadline, options = {}) {
  const ctx = context(loadline, options);
  return (req, res, next) => {
    gate(ctx, req, res, next);
  };
}

/** `app.use(loadline.koa())`, for services that do not preload the SDK. */
function koa(loadline, options = {}) {
  const ctx = context(loadline, options);
  return async (koaCtx, next) => {
    const { req, res } = koaCtx;
    if (req[kTracked] || ctx.pool.enforcedBy === 'proxy') return next();
    req[kTracked] = true;
    const admitted = ctx.pool._enterOrWait(classify(req, options), queueTimeout(ctx));
    if (admitted !== true && (await admitted) !== true) {
      koaCtx.status = options.shedStatus || 503;
      koaCtx.set('retry-after', '1');
      koaCtx.set('x-loadline', 'shed');
      koaCtx.body = 'overloaded, retry shortly\n';
      return undefined;
    }
    if (res.destroyed || res.closed) {
      ctx.pool._leave(performance.now(), false);
      return undefined;
    }
    track(ctx.pool, res);
    return next();
  };
}

module.exports = { install, uninstall, express, koa };
