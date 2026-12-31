'use strict';

const { Pool, OverloadedError } = require('./pool');
const { Client } = require('./client');
const { createRuntimeProbe } = require('./runtime');
const { spawnAgent } = require('./agent');
const http = require('./http');
const integrations = require('./integrations');

const DEFAULT_REPORT_MS = 250;
/** How long limits are kept after the agent goes away, ms. */
const DEFAULT_HOLD_MS = 5000;
const PROFILES = ['latency', 'balanced', 'throughput'];

function disabled() {
  return /^(1|true|yes)$/i.test(process.env.LOADLINE_DISABLED || '');
}

class Loadline {
  constructor(options = {}) {
    this.options = { ...options };
    this.pools = new Map();
    this.started = false;
    this.connected = false;
    this.client = null;
    this.runtime = null;
    this.agent = null;
    this.welcome = null;
    this.proxied = new Set();
    this.reportMs = DEFAULT_REPORT_MS;
    this._gauges = new Map();
    this._pressures = new Map();
    this._timer = null;
    this._hold = null;
    for (const method of [
      'start', 'stop', 'pool', 'gauge', 'pressure', 'status', 'profile',
      'instrumentHttp', 'instrumentConsumers', 'express', 'koa', 'consumer',
    ]) {
      this[method] = this[method].bind(this);
    }
  }

  _log(message) {
    if (this.options.debug || /\bloadline\b/.test(process.env.NODE_DEBUG || '')) {
      process.stderr.write(`loadline: ${message}\n`);
    }
  }

  /**
   * Connects to the agent, starting one if there is none. Safe to call more
   * than once. Without an agent the SDK does nothing and limits nothing.
   */
  start(options = {}) {
    if (this.started) return this;
    Object.assign(this.options, options);
    this.started = true;
    if (disabled()) return this;
    let socket = this.options.socket || process.env.LOADLINE_SOCKET;
    if (!socket && this.options.spawn !== false) {
      this.agent = spawnAgent(this.options, (m) => this._log(m));
      socket = this.agent && this.agent.socket;
    }
    if (!socket) return this;
    this.socket = socket;
    if (this.options.runtime !== false) this.runtime = createRuntimeProbe();
    this.client = new Client(socket, {
      connect: () => this._onConnect(),
      disconnect: () => this._onDisconnect(),
      message: (message) => this._onMessage(message),
    });
    this.client.connect();
    this._schedule(this.options.reportMs || DEFAULT_REPORT_MS);
    return this;
  }

  /** Disconnects and removes every limit. */
  stop() {
    clearInterval(this._timer);
    clearTimeout(this._hold);
    this._timer = null;
    if (this.client) this.client.close();
    if (this.runtime) this.runtime.stop();
    if (this.agent) this.agent.stop();
    http.uninstall(this);
    this.client = null;
    this.runtime = null;
    this.agent = null;
    this.connected = false;
    this.started = false;
    for (const pool of this.pools.values()) pool._setLimit(null);
  }

  /** The profile in effect: the one asked for, the agent's, or `balanced`. */
  profile(preferred) {
    const candidates = [preferred, this.options.profile, process.env.LOADLINE_PROFILE, this.welcome && this.welcome.profile];
    return candidates.find((p) => PROFILES.includes(p)) || 'balanced';
  }

  /** The pool called `name`, created on first use. */
  pool(name, options = {}) {
    let pool = this.pools.get(name);
    if (pool) return pool;
    if (!this.started) this.start();
    pool = new Pool(name, options);
    if (this.proxied.has(name)) pool._setLimit(null, 'proxy');
    this.pools.set(name, pool);
    this._declare(pool);
    return pool;
  }

  /**
   * Publishes a number, such as a queue's depth, with loadline's metrics.
   * `value` may be a function, called at every report.
   */
  gauge(name, value) {
    if (value === undefined || value === null) this._gauges.delete(name);
    else this._gauges.set(name, value);
  }

  /**
   * Tells loadline about a constraint only the service knows, such as a
   * database connection pool: 1.0 means at its target, above it loadline
   * backs off. `value` may be a function.
   */
  pressure(name, value) {
    if (value === undefined || value === null) this._pressures.delete(name);
    else this._pressures.set(name, value);
  }

  status() {
    return {
      connected: this.connected,
      socket: this.socket || null,
      observeOnly: Boolean(this.welcome && this.welcome.observe_only),
      pools: [...this.pools.values()].map((pool) => ({
        name: pool.name,
        limit: pool.limit,
        inflight: pool.inflight,
        waiting: pool.waiting,
        enforcedBy: pool.enforcedBy,
      })),
    };
  }

  /** Gates every HTTP server of this process. Returns the pool. */
  instrumentHttp(options) {
    return http.install(this, options);
  }

  /** Automatic support for known consumer libraries (sqs-consumer). */
  instrumentConsumers() {
    integrations.instrumentConsumers(this);
  }

  express(options) {
    return http.express(this, options);
  }

  koa(options) {
    return http.koa(this, options);
  }

  consumer(handler, options) {
    return integrations.consumer(this, handler, options);
  }

  // -- protocol ---------------------------------------------------------------

  _schedule(ms) {
    this.reportMs = Math.min(5000, Math.max(50, ms));
    clearInterval(this._timer);
    this._timer = setInterval(() => this._report(), this.reportMs);
    this._timer.unref();
  }

  _declare(pool) {
    if (!this.connected) return;
    const { profile, priority, max, min } = pool.options;
    this.client.send({ t: 'pool', name: pool.name, profile, priority, max, min });
  }

  _onConnect() {
    this.connected = true;
    clearTimeout(this._hold);
    this._log(`connected to ${this.socket}`);
    this.client.send({ t: 'hello', pid: process.pid, runtime: `node ${process.versions.node}` });
    for (const pool of this.pools.values()) {
      pool.enforcedBy = 'sdk';
      this._declare(pool);
    }
  }

  _onDisconnect() {
    this.connected = false;
    this._log('agent went away');
    // A limit is only as good as the agent adjusting it. An agent that
    // restarts is back within moments; one that stays away must not leave
    // the service throttled on a number nobody is watching.
    clearTimeout(this._hold);
    this._hold = setTimeout(() => {
      this.proxied.clear();
      for (const pool of this.pools.values()) {
        pool.enforcedBy = 'sdk';
        pool._setLimit(null);
      }
    }, this.options.holdMs ?? DEFAULT_HOLD_MS);
    this._hold.unref();
  }

  _onMessage(message) {
    if (message.t === 'welcome') {
      this.welcome = message;
      this.proxied = new Set(Array.isArray(message.proxied) ? message.proxied : []);
      for (const name of this.proxied) {
        const pool = this.pools.get(name);
        if (pool) pool._setLimit(null, 'proxy');
      }
      if (!this.options.reportMs && Number.isFinite(message.report_ms)) this._schedule(message.report_ms);
    } else if (message.t === 'limits' && message.pools) {
      for (const [name, entry] of Object.entries(message.pools)) {
        const pool = this.pools.get(name);
        if (pool && entry) pool._setLimit(entry.limit, entry.enforced_by);
      }
    }
  }

  _report() {
    if (!this.connected) {
      // Keep windows short so that the first report after a reconnect does
      // not carry minutes of history.
      for (const pool of this.pools.values()) pool._report();
      return;
    }
    const pools = {};
    for (const pool of this.pools.values()) {
      const report = pool._report();
      if (pool.enforcedBy !== 'proxy') pools[pool.name] = report;
    }
    const message = { t: 'report', pools };
    if (this.runtime) message.runtime = this.runtime.sample(this.reportMs);
    const gauges = evaluate(this._gauges);
    if (gauges) message.gauges = gauges;
    const pressure = evaluate(this._pressures);
    if (pressure) message.pressure = pressure;
    this.client.send(message);
  }
}

function evaluate(entries) {
  if (entries.size === 0) return null;
  const out = {};
  for (const [name, value] of entries) {
    let number;
    try {
      number = typeof value === 'function' ? value() : value;
    } catch {
      continue;
    }
    if (Number.isFinite(number)) out[name] = number;
  }
  return out;
}

module.exports = { Loadline, OverloadedError };
