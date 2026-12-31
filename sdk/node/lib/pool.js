'use strict';

// A pool is one class of work with its own limit: the messages of one queue,
// the requests of one server. The agent decides the limit; the pool enforces
// it here, in the process doing the work, so that admitting work costs no
// round trip.

const { EventEmitter } = require('node:events');
const { performance } = require('node:perf_hooks');

/** Latency samples kept per report. The agent needs a sample, not all of them. */
const SAMPLES = 256;

class OverloadedError extends Error {
  constructor(pool, reason) {
    super(`loadline: pool "${pool}" is at its limit (${reason})`);
    this.name = 'OverloadedError';
    this.code = 'ELOADLINE_OVERLOADED';
    this.pool = pool;
    /** `full`: no room to wait. `timeout`: waited as long as allowed. */
    this.reason = reason;
  }
}

/** In-flight count below which work of this priority is admitted. Mirrors the agent. */
function ceiling(limit, priority) {
  switch (priority) {
    case 'critical':
      return limit + Math.max(1, Math.floor(limit / 10));
    case 'low':
      return Math.max(1, Math.floor((limit * 8) / 10));
    default:
      return limit;
  }
}

class Pool extends EventEmitter {
  constructor(name, options = {}) {
    super();
    this.name = name;
    this.options = options;
    /** Concurrent work allowed in this process. `null` means no limit. */
    this.limit = null;
    /** `proxy` when a loadline proxy in front already limits this work. */
    this.enforcedBy = 'sdk';
    this.inflight = 0;
    this._waiters = [];
    this._idle = [];
    this._since = performance.now();
    this._windowStart = this._since;
    this._area = 0;
    this._max = 0;
    this._done = 0;
    this._blocked = 0;
    this._rejected = 0;
    this._lat = [];
    this._seen = 0;
  }

  /** Slots free right now. `Infinity` while there is no limit. */
  get available() {
    return this.limit === null ? Infinity : Math.max(0, this.limit - this.inflight);
  }

  /** Callers waiting for a slot. */
  get waiting() {
    return this._waiters.length;
  }

  /**
   * Takes a slot, waiting for one if needed, and returns the function that
   * gives it back. `timeout` (ms) bounds the wait; by default there is none,
   * which is what a queue consumer wants: work waits instead of failing.
   */
  async acquire(options = {}) {
    const timeout = options.timeout === undefined ? Infinity : options.timeout;
    const admitted = this._enterOrWait(options.priority || 'normal', timeout, options.signal);
    if (admitted !== true) {
      const outcome = await admitted;
      if (outcome !== true) throw new OverloadedError(this.name, outcome);
    }
    const start = performance.now();
    let released = false;
    return (record) => {
      if (released) return;
      released = true;
      this._leave(start, record !== false);
    };
  }

  /** Runs `fn` in a slot. */
  async run(fn, options) {
    const release = await this.acquire(options);
    try {
      return await fn();
    } finally {
      release();
    }
  }

  /** Runs `fn` if a slot is free right now, otherwise rejects with `OverloadedError`. */
  tryRun(fn, options) {
    return this.run(fn, { ...options, timeout: 0 });
  }

  /**
   * Resolves with the number of slots free (at most `max`) once there is at
   * least one. For loops that fetch work: ask how much to fetch, then fetch.
   */
  capacity(options = {}) {
    const max = options.max === undefined ? Infinity : Math.max(1, Math.floor(options.max));
    const room = this._room(max);
    if (room > 0) return Promise.resolve(room);
    this._blocked++;
    return new Promise((resolve) => {
      this._idle.push({ max, resolve });
    });
  }

  /**
   * How much a fetch loop may take now. Until there is a limit, `max` is all
   * it may have in flight: a source that never runs dry would otherwise be
   * emptied into memory before there is anything to judge a limit by.
   */
  _room(max) {
    const free = this.limit === null ? max - this.inflight : this.available;
    return Math.max(0, Math.min(max, free));
  }

  // -- internals, shared with the HTTP instrumentation ----------------------

  _admissible(priority) {
    return this.limit === null || this.inflight < ceiling(this.limit, priority);
  }

  _advance() {
    const now = performance.now();
    this._area += this.inflight * (now - this._since);
    this._since = now;
  }

  _enter() {
    this._advance();
    this.inflight++;
    if (this.inflight > this._max) this._max = this.inflight;
  }

  _tryEnter(priority) {
    if (!this._admissible(priority)) return false;
    this._enter();
    return true;
  }

  /**
   * `true` when admitted at once. Otherwise a promise of `true` (a slot came
   * up), `'full'` or `'timeout'`.
   */
  _enterOrWait(priority, timeout, signal) {
    if (this._tryEnter(priority)) return true;
    this._blocked++;
    if (Number.isFinite(timeout)) {
      // Waiting rides out a burst. A long line only turns overload into
      // latency, so the line is short relative to the limit.
      const room = this.limit === null ? 0 : Math.max(Math.floor(this.limit / 2), 4);
      if (timeout <= 0 || this._waiters.length >= room) {
        this._rejected++;
        return Promise.resolve('full');
      }
    }
    return new Promise((resolve, reject) => {
      const waiter = { priority, resolve, timer: null, abort: null };
      const leave = () => {
        const i = this._waiters.indexOf(waiter);
        if (i < 0) return false;
        this._waiters.splice(i, 1);
        this._settle(waiter);
        return true;
      };
      if (Number.isFinite(timeout)) {
        waiter.timer = setTimeout(() => {
          if (leave()) {
            this._rejected++;
            resolve('timeout');
          }
        }, timeout);
      }
      if (signal) {
        waiter.signal = signal;
        waiter.abort = () => {
          if (leave()) reject(signal.reason || new Error('aborted'));
        };
        if (signal.aborted) return reject(signal.reason || new Error('aborted'));
        signal.addEventListener('abort', waiter.abort, { once: true });
      }
      this._waiters.push(waiter);
    });
  }

  _settle(waiter) {
    if (waiter.timer) clearTimeout(waiter.timer);
    if (waiter.abort) waiter.signal.removeEventListener('abort', waiter.abort);
  }

  _leave(start, record) {
    this._advance();
    if (this.inflight > 0) this.inflight--;
    if (record) {
      this._done++;
      const ms = Math.round((this._since - start) * 100) / 100;
      // Reservoir sampling: every completion has the same chance to be kept.
      this._seen++;
      if (this._lat.length < SAMPLES) {
        this._lat.push(ms);
      } else {
        const i = Math.floor(Math.random() * this._seen);
        if (i < SAMPLES) this._lat[i] = ms;
      }
    }
    this._wake();
  }

  /** Hands free slots to waiters. One that cannot be admitted yet does not hold up the rest. */
  _wake() {
    for (let i = 0; i < this._waiters.length; ) {
      const waiter = this._waiters[i];
      if (this._admissible(waiter.priority)) {
        this._waiters.splice(i, 1);
        this._settle(waiter);
        this._enter();
        waiter.resolve(true);
      } else {
        i++;
      }
    }
    if (this._idle.length > 0 && this.available > 0) {
      const idle = this._idle;
      this._idle = [];
      for (const waiter of idle) {
        const room = this._room(waiter.max);
        if (room > 0) waiter.resolve(room);
        else this._idle.push(waiter);
      }
    }
  }

  _setLimit(limit, enforcedBy) {
    if (enforcedBy) this.enforcedBy = enforcedBy;
    const next =
      this.enforcedBy === 'proxy' || limit === null || limit === undefined
        ? null
        : Math.max(1, Math.floor(limit));
    if (next === this.limit) return;
    this.limit = next;
    this.emit('limit', next);
    this._wake();
  }

  /** What happened since the last report, in the shape the agent expects. */
  _report() {
    this._advance();
    const elapsed = Math.max(1e-3, this._since - this._windowStart);
    const report = {
      done: this._done,
      blocked: this._blocked,
      rejected: this._rejected,
      inflight: this.inflight,
      max_inflight: Math.max(this._max, this.inflight),
      avg_inflight: Math.round((this._area / elapsed) * 1000) / 1000,
      lat: this._lat,
    };
    this._windowStart = this._since;
    this._area = 0;
    this._max = this.inflight;
    this._done = 0;
    this._blocked = 0;
    this._rejected = 0;
    this._lat = [];
    this._seen = 0;
    return report;
  }
}

module.exports = { Pool, OverloadedError, ceiling };
