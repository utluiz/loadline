import type { IncomingMessage, ServerResponse } from 'node:http';
import type { EventEmitter } from 'node:events';

export type Profile = 'latency' | 'balanced' | 'throughput';
export type Priority = 'critical' | 'normal' | 'low';

export interface StartOptions {
  /** Unix socket of the agent. Defaults to `LOADLINE_SOCKET`. */
  socket?: string;
  /** Start an agent when there is none to connect to. Default `true`. */
  spawn?: boolean;
  /** Profile for an agent this SDK starts, and for default queue timeouts. */
  profile?: Profile;
  /** Service name for an agent this SDK starts. */
  name?: string;
  /** Report event-loop, heap and garbage-collection readings. Default `true`. */
  runtime?: boolean;
  /** Log connection events to stderr. Also enabled by `NODE_DEBUG=loadline`. */
  debug?: boolean;
  /** How long limits are kept after the agent goes away, ms. Default 5000. */
  holdMs?: number;
  /** Report interval, ms. By default the agent decides. */
  reportMs?: number;
}

export interface PoolOptions {
  profile?: Profile;
  /** Which pools back off first when the node is under pressure. */
  priority?: Priority;
  /** Never allow more concurrent work than this in the pool, across processes. */
  max?: number;
  /** Never limit the pool below this. */
  min?: number;
}

export interface AcquireOptions {
  /** How long to wait for a slot, ms. Default: as long as it takes. */
  timeout?: number;
  priority?: Priority;
  signal?: AbortSignal;
}

/** Gives the slot back. Pass `false` to leave the duration out of the latency statistics. */
export type Release = (record?: boolean) => void;

export class Pool extends EventEmitter {
  readonly name: string;
  /** Concurrent work allowed in this process. `null` means no limit. */
  readonly limit: number | null;
  readonly inflight: number;
  readonly available: number;
  readonly waiting: number;
  readonly enforcedBy: 'sdk' | 'proxy';
  acquire(options?: AcquireOptions): Promise<Release>;
  run<T>(fn: () => T | Promise<T>, options?: AcquireOptions): Promise<T>;
  tryRun<T>(fn: () => T | Promise<T>, options?: Omit<AcquireOptions, 'timeout'>): Promise<T>;
  /**
   * Resolves with the number of free slots (at most `max`) once there is one.
   * Until loadline has set a limit, `max` is also the most a fetch loop has in
   * flight.
   */
  capacity(options?: { max?: number }): Promise<number>;
  on(event: 'limit', listener: (limit: number | null) => void): this;
}

export class OverloadedError extends Error {
  readonly code: 'ELOADLINE_OVERLOADED';
  readonly pool: string;
  readonly reason: 'full' | 'timeout';
}

export interface HttpOptions extends PoolOptions {
  /** Pool name. Default `http`. */
  pool?: string;
  /** How long a request may wait for a slot, ms. Default depends on the profile. */
  queueTimeout?: number;
  /** Status for requests that are turned away. Default 503. */
  shedStatus?: number;
  /** A nonempty list replaces User-Agent detection for health checks. */
  healthPaths?: string[];
  /** Chooses a priority per request. Return nothing for the default. */
  priority?: (req: IncomingMessage) => Priority | undefined | void;
}

export interface ConsumerOptions {
  /** Pool, or the name of one. Default `consumer`. */
  pool?: string | Pool;
  /** Default `throughput`. */
  profile?: Profile;
  max?: number;
  min?: number;
  /** Priority of each call within the pool. */
  priority?: Priority;
  poolPriority?: Priority;
  signal?: AbortSignal;
}

export interface Status {
  connected: boolean;
  socket: string | null;
  observeOnly: boolean;
  pools: Array<{
    name: string;
    limit: number | null;
    inflight: number;
    waiting: number;
    enforcedBy: 'sdk' | 'proxy';
  }>;
}

export class Loadline {
  constructor(options?: StartOptions);
  start(options?: StartOptions): this;
  stop(): void;
  pool(name: string, options?: PoolOptions): Pool;
  gauge(name: string, value: number | (() => number) | null): void;
  pressure(name: string, value: number | (() => number) | null): void;
  status(): Status;
  profile(preferred?: Profile): Profile;
  instrumentHttp(options?: HttpOptions): Pool;
  instrumentConsumers(): void;
  express(options?: HttpOptions): (req: IncomingMessage, res: ServerResponse, next: (error?: unknown) => void) => void;
  koa(options?: HttpOptions): (ctx: any, next: () => Promise<unknown>) => Promise<unknown>;
  consumer<A extends unknown[], R>(
    handler: (...args: A) => R | Promise<R>,
    options?: ConsumerOptions,
  ): ((...args: A) => Promise<R>) & { pool: Pool };
}

declare const loadline: Loadline & {
  default: Loadline;
  Loadline: typeof Loadline;
  OverloadedError: typeof OverloadedError;
};

export default loadline;
export const start: Loadline['start'];
export const stop: Loadline['stop'];
export const pool: Loadline['pool'];
export const gauge: Loadline['gauge'];
export const pressure: Loadline['pressure'];
export const status: Loadline['status'];
export const instrumentHttp: Loadline['instrumentHttp'];
export const instrumentConsumers: Loadline['instrumentConsumers'];
export const express: Loadline['express'];
export const koa: Loadline['koa'];
export const consumer: Loadline['consumer'];
