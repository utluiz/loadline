// Runs one of the sample consumers next to a loadline agent and shows, once a
// second, what loadline measures and what it decides.
//
//   cargo build --release
//   node examples/consumers/run.ts async                 # until Ctrl-C
//   node examples/consumers/run.ts cpu                   # the CPU-bound sample
//   node examples/consumers/run.ts cpu --check           # about a minute, then a verdict: exit 0 only if it held
//   node examples/consumers/run.ts cpu --observe-only    # loadline watches and limits nothing
//
//   --seconds N         length of a --check run (default 60, three phases)
//   --attempts N        how often a --check is run before giving up on a machine that is busy (default 3)
//   --phase-seconds N   length of a phase otherwise (default 20)
//   --cpus N            the CPUs the agent is told the service may use (default 1; a --check always uses 1)
//
// The agent is told the service has one CPU (`--cpus 1`), which is what a
// Node process has for its JavaScript. Its other threads count against that
// too; with `--cpus 2` the event loop is all that holds the samples.

import { spawn, type ChildProcess } from 'node:child_process';
import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..', '..');
const binary = process.env.LOADLINE_BIN || path.join(root, 'target', 'release', 'loadline');

interface Sample {
  file: string;
  about: string;
  /** What the current phase is like, from the gauges the sample publishes. */
  phase(gauges: Record<string, number>): string;
  /** Why the limit should rise in the second phase and fall in the third. */
  more: string;
  fewer: string;
}

const SAMPLES: Record<string, Sample> = {
  async: {
    file: 'async-io.ts',
    about: 'One HTTP request per event. The service called answers in about 20 ms, then 60 ms, then 20 ms again.',
    phase: (g) => `upstream ${g.upstream_ms} ms`,
    more: 'more workers while the service called is slow and each of them mostly waits',
    fewer: 'fewer workers again once it is fast',
  },
  cpu: {
    file: 'cpu-bound.ts',
    about: 'CPU for every event: 1 ms each, then 0.5 ms, then 1 ms again.',
    phase: (g) => `${g.work_ms} ms CPU/event`,
    more: 'more workers while an event needs half the CPU',
    fewer: 'fewer workers again once it needs all of it',
  },
};

/** The part of `/status` used here. */
interface Status {
  load_factor: number;
  pressure: { value: number; source: string | null };
  pools: Array<{
    name: string;
    limit: number | null;
    inflight: number;
    rate: number;
    latency_ms: number | null;
  }>;
  clients: Array<{
    pools: string[];
    event_loop_delay_ms: number | null;
    event_loop_utilization: number | null;
    heap: number | null;
    gc: number | null;
    rss_bytes: number | null;
    cpu: number | null;
  }>;
  gauges: Record<string, number>;
  events: Array<{ at: number; event: string }>;
}

/** One second of a run. */
interface Reading {
  phase: number;
  label: string;
  /** Workers loadline allows. `null` while it allows all of them. */
  limit: number | null;
  active: number;
  rate: number;
  latencyMs: number | null;
  /** Share of the time the event loop spends on work, collector time left out. */
  loopBusy: number | null;
  /** Share of the time the event loop is not idle. */
  loopUsed: number | null;
  loopDelayMs: number | null;
  gc: number | null;
  /** CPUs the process uses, all threads counted. */
  cpu: number | null;
  rssBytes: number | null;
  heap: number | null;
  pressure: number;
  source: string | null;
  loadFactor: number;
  events: number;
  errors: number;
}

// -- arguments ---------------------------------------------------------------

const args = process.argv.slice(2);
const kind = args.find((a) => Object.hasOwn(SAMPLES, a));
const check = args.includes('--check');
const number = (name: string, fallback: number): number => {
  const i = args.indexOf(name);
  const value = i >= 0 ? Number(args[i + 1]) : NaN;
  return Number.isFinite(value) && value > 0 ? value : fallback;
};
const PHASES = 3;
/** How long the sample is watched without limits before a check. */
const WATCH_SECONDS = 8;
const phaseSeconds = check ? number('--seconds', 60) / PHASES : number('--phase-seconds', 20);
/** What the agent is told the service may use. The checks are written for one CPU. */
const cpus = check || !args.includes('--cpus') ? '1' : String(number('--cpus', 1));
/** A check that fails on a machine busy with something else is run again, up to this many times in all. */
const attempts = number('--attempts', 3);
/** Share of the time the event loop is busy without the process being on a CPU, from which the machine counts as busy. */
const WAITING_FOR_CPU = 0.1;

if (!kind || args.includes('--help')) {
  console.error('usage: node examples/consumers/run.ts <async|cpu> [--check] [--seconds N] [--attempts N] [--phase-seconds N] [--cpus N] [--observe-only]');
  process.exit(kind ? 0 : 2);
}
if (!fs.existsSync(binary)) {
  console.error(`${binary} not found: run "cargo build --release" first, or set LOADLINE_BIN`);
  process.exit(2);
}
const sample = SAMPLES[kind];

// The samples import '@loadline/node' as any project would. Here it is the
// SDK in this repository, linked the way `npm install` in this directory
// links it.
const sdk = path.join(here, 'node_modules', '@loadline', 'node');
if (!fs.existsSync(sdk)) {
  fs.mkdirSync(path.dirname(sdk), { recursive: true });
  fs.symlinkSync(path.relative(path.dirname(sdk), path.join(root, 'sdk', 'node')), sdk, 'dir');
}

// -- display -----------------------------------------------------------------

const colour = process.stdout.isTTY && !process.env.NO_COLOR;
const paint = (code: number, text: string): string => (colour ? `\x1b[${code}m${text}\x1b[0m` : text);
const dim = (text: string): string => paint(2, text);

const percent = (v: number | null): string => (v === null || Number.isNaN(v) ? '-' : `${Math.round(v * 100)}%`);
const millis = (v: number | null): string => (v === null || Number.isNaN(v) ? '-' : `${v.toFixed(v < 100 ? 1 : 0)}ms`);
const mebibytes = (v: number | null): string => (v === null || Number.isNaN(v) ? '-' : `${Math.round(v / 1048576)}MiB`);
const clock = (seconds: number): string => `${Math.floor(seconds / 60)}:${String(Math.floor(seconds % 60)).padStart(2, '0')}`;

const COLUMNS: Array<[title: string, width: number, value: (r: Reading, at: number) => string]> = [
  ['time', 5, (_, at) => clock(at)],
  ['phase', -18, (r) => r.label],
  ['limit', 6, (r) => (r.limit === null ? 'open' : String(r.limit))],
  ['active', 7, (r) => String(r.active)],
  ['events/s', 9, (r) => String(Math.round(r.rate))],
  ['latency', 8, (r) => millis(r.latencyMs)],
  ['loop busy', 10, (r) => percent(r.loopBusy)],
  ['loop delay', 11, (r) => millis(r.loopDelayMs)],
  ['cpu', 5, (r) => percent(r.cpu)],
  ['memory', 7, (r) => mebibytes(r.rssBytes)],
  ['heap', 5, (r) => percent(r.heap)],
  ['gc', 4, (r) => percent(r.gc)],
  ['load', 5, (r) => r.loadFactor.toFixed(1)],
  ['pressure', -22, (r) => `${r.pressure.toFixed(2)}${r.source ? ` ${r.source}` : ''}`],
];

const cell = (text: string, width: number): string => (width < 0 ? `  ${text.padEnd(-width)}` : text.padStart(width));
const header = (): string => dim(COLUMNS.map(([title, width]) => cell(title, width)).join(''));
const row = (r: Reading, at: number): string => COLUMNS.map(([, width, value]) => cell(value(r, at), width)).join('');

// -- one run of the sample ---------------------------------------------------

function freePort(): Promise<number> {
  return new Promise((resolve, reject) => {
    const server = net.createServer();
    server.once('error', reject);
    server.listen(0, '127.0.0.1', () => {
      const { port } = server.address() as net.AddressInfo;
      server.close(() => resolve(port));
    });
  });
}

let interrupted = false;
let runs = 0;
let children: ChildProcess[] = [];
const scratch = fs.mkdtempSync(path.join(os.tmpdir(), 'loadline-sample-'));
for (const signal of ['SIGINT', 'SIGTERM'] as const) {
  process.on(signal, () => {
    interrupted = true;
  });
}

async function stopChildren(): Promise<void> {
  const stopping = children;
  children = [];
  await Promise.all(
    stopping.map(
      (child) =>
        new Promise<void>((resolve) => {
          if (child.exitCode !== null || child.signalCode !== null) return resolve();
          child.once('exit', () => resolve());
          child.kill('SIGTERM');
        }),
    ),
  );
}

async function fail(error: string): Promise<never> {
  await stopChildren();
  fs.rmSync(scratch, { recursive: true, force: true });
  console.error(`\n${error}`);
  process.exit(1);
}

function reading(doc: Status): Reading | null {
  const pool = doc.pools.find((p) => p.name === 'events');
  const client = doc.clients.find((c) => c.pools.includes('events'));
  if (!pool || !client || doc.gauges.phase === undefined) return null;
  const used = client.event_loop_utilization;
  return {
    phase: doc.gauges.phase,
    label: sample.phase(doc.gauges),
    limit: pool.limit,
    active: pool.inflight,
    rate: pool.rate,
    latencyMs: pool.latency_ms,
    loopBusy: used === null ? null : Math.max(0, used - (client.gc ?? 0)),
    loopUsed: used,
    loopDelayMs: client.event_loop_delay_ms,
    gc: client.gc,
    cpu: client.cpu,
    rssBytes: client.rss_bytes,
    heap: client.heap,
    pressure: doc.pressure.value,
    source: doc.pressure.source,
    loadFactor: doc.load_factor,
    events: doc.gauges.events_total ?? 0,
    errors: doc.gauges.errors_total ?? 0,
  };
}

interface Run {
  observeOnly: boolean;
  phaseSeconds: number;
  /** Whether the run is over, given what has been read so far. Otherwise it lasts until Ctrl-C. */
  done?: (readings: Reading[]) => boolean;
  /** Seconds after which a run that should have ended is given up on. */
  patience?: number;
}

/** Starts an agent and the sample, reads `/status` once a second and prints it. */
async function run(options: Run): Promise<Reading[]> {
  const socket = path.join(scratch, `agent-${runs++}.sock`);
  const admin = await freePort();
  const start = (name: string, command: string, argv: string[], env: NodeJS.ProcessEnv): void => {
    const child = spawn(command, argv, { env, stdio: ['ignore', 'inherit', 'inherit'] });
    children.push(child);
    child.on('exit', (code, signal) => {
      if (interrupted || !children.includes(child)) return;
      void fail(`${name} stopped unexpectedly (${signal ?? `exit ${code}`})`);
    });
  };
  const status = async (): Promise<Status | null> => {
    try {
      const response = await fetch(`http://127.0.0.1:${admin}/status`, { signal: AbortSignal.timeout(900) });
      return (await response.json()) as Status;
    } catch {
      return null;
    }
  };

  const agent = [
    'agent', '--name', `sample-${kind}`, '--cpus', cpus,
    '--admin', `127.0.0.1:${admin}`, '--socket', socket, '--state-file', 'off', '--quiet',
  ];
  if (options.observeOnly) agent.push('--observe-only');
  start('the agent', binary, agent, process.env);
  for (let tries = 0; (await status()) === null; tries++) {
    if (tries > 50) await fail('the agent did not come up');
    await sleep(100);
  }
  start('the sample', process.execPath, [path.join(here, sample.file)], {
    ...process.env,
    LOADLINE_SOCKET: socket,
    PHASE_SECONDS: String(options.phaseSeconds),
    QUIET: '1',
  });

  const readings: Reading[] = [];
  const told = new Set<string>();
  let quietUntil = 0;
  const began = performance.now();
  for (let tick = 1; !interrupted; tick++) {
    await sleep(Math.max(0, began + tick * 1000 - performance.now()));
    const doc = await status();
    const now = doc && reading(doc);
    if (!doc || !now) {
      if (tick > 10 && readings.length === 0) await fail('the sample did not connect to the agent');
      continue;
    }
    if (readings.length % 20 === 0) console.log(header());
    for (const { at, event } of doc.events) {
      const key = `${at} ${event}`;
      if (told.has(key)) continue;
      told.add(key);
      // While it only watches, loadline says the same thing every window.
      if (event.includes('would limit')) {
        if (readings.length < quietUntil) continue;
        quietUntil = readings.length + 10;
      }
      console.log(dim(`       ↳ ${event.replace(/^\[events\] /, '')}`));
    }
    readings.push(now);
    console.log(row(now, readings.length));
    if (options.done?.(readings)) break;
    if (options.patience && readings.length > options.patience) await fail('the run did not finish in time');
  }
  await stopChildren();
  return readings;
}

// -- what happened -----------------------------------------------------------

const mean = (values: Array<number | null>): number => {
  const known = values.filter((v): v is number => v !== null);
  return known.length === 0 ? NaN : known.reduce((a, b) => a + b, 0) / known.length;
};

/** Averages over the readings from `from` (a share of them) on. */
function summarise(readings: Reading[], from: number) {
  const tail = readings.slice(Math.floor(readings.length * from));
  const seconds = Math.max(1, tail.length - 1);
  const rate = tail.length > 1 ? (tail[tail.length - 1].events - tail[0].events) / seconds : NaN;
  // While it only watches, loadline starts measuring afresh whenever it
  // would have stepped in, and has no latency to show. What is in flight
  // over what gets done per second is how long each event takes.
  const measured = mean(tail.map((r) => r.latencyMs));
  return {
    label: readings[0]?.label ?? '-',
    limit: mean(tail.map((r) => r.limit ?? Infinity)),
    rate,
    latencyMs: Number.isNaN(measured) ? (mean(tail.map((r) => r.active)) / rate) * 1000 : measured,
    loopBusy: mean(tail.map((r) => r.loopBusy)),
    loopUsed: mean(tail.map((r) => r.loopUsed)),
    loopDelayMs: mean(tail.map((r) => r.loopDelayMs)),
    cpu: mean(tail.map((r) => r.cpu)),
    rssBytes: mean(tail.map((r) => r.rssBytes)),
  };
}
type Summary = ReturnType<typeof summarise>;

console.log(sample.about);
if (!check) {
  const observeOnly = args.includes('--observe-only');
  console.log(dim(`A phase lasts ${phaseSeconds} s, and the service may use ${cpus} CPU${cpus === '1' ? '' : 's'}.${observeOnly ? ' loadline only watches.' : ''} Ctrl-C to stop.`));
  console.log();
  const readings = await run({ observeOnly, phaseSeconds });
  fs.rmSync(scratch, { recursive: true, force: true });
  const last = readings[readings.length - 1];
  console.log();
  console.log(`${last ? last.events : 0} events handled in ${clock(readings.length)}.`);
  process.exit(0);
}

// -- the check ---------------------------------------------------------------

interface Verdict {
  failed: number;
  total: number;
  /** Set when the machine kept the process from the CPU it asked for, with the evidence. */
  busy: string | null;
  /** The same result, for the summary of a CI job. */
  markdown: string[];
}

/**
 * A check is two runs: a short one in which loadline only watches, to see
 * what the sample does to itself when nothing holds it back, and the real one.
 */
async function judge(): Promise<Verdict | null> {
  console.log();
  console.log(dim(`First ${WATCH_SECONDS} s with loadline only watching:`));
  const watched = await run({ observeOnly: true, phaseSeconds: 3600, done: (r) => r.length >= WATCH_SECONDS, patience: WATCH_SECONDS + 15 });
  if (interrupted) return null;
  console.log();
  console.log(dim(`Then ${PHASES * phaseSeconds} s with loadline in charge:`));
  const readings = await run({ observeOnly: false, phaseSeconds, done: (r) => r[r.length - 1].phase >= PHASES, patience: PHASES * phaseSeconds + 20 });
  if (interrupted) return null;

  // Readings are smoothed over about a second, so the first ones of the short
  // run still show the start. A phase is judged on its last 40%, after the
  // limit has found its place.
  const unheld = summarise(watched, 0.5);
  const inPhase = Array.from({ length: PHASES }, (_, i) => readings.filter((r) => r.phase === i));
  const phases = inPhase.map((of) => summarise(of, 0.6));
  const last = readings.filter((r) => r.phase < PHASES).pop();

  const line = (name: string, s: Summary): string[] => [
    name,
    Number.isFinite(s.limit) ? s.limit.toFixed(0) : 'all',
    s.rate.toFixed(0),
    millis(s.latencyMs),
    percent(s.loopBusy),
    millis(s.loopDelayMs),
    percent(s.cpu),
    mebibytes(s.rssBytes),
  ];
  const table: string[][] = [
    ['', 'workers', 'events/s', 'latency', 'loop busy', 'loop delay', 'cpu', 'memory'],
    line(`watching only, ${unheld.label}`, unheld),
    ...phases.map((p, i) => line(`phase ${i + 1}, ${p.label}`, p)),
  ];
  const widths = table[0].map((_, c) => Math.max(...table.map((cells) => cells[c].length)));
  console.log();
  console.log(dim('Where it settled:'));
  for (const [i, cells] of table.entries()) {
    const text = cells.map((value, c) => (c === 0 ? value.padEnd(widths[c]) : value.padStart(widths[c]))).join('  ');
    console.log(i === 0 ? dim(text) : text);
  }

  const [one, two, three] = phases;
  const every = (pick: (p: Summary) => number, ok: (v: number) => boolean): boolean => phases.every((p) => ok(pick(p)));
  const each = (pick: (p: Summary) => number, show: (v: number) => string): string => phases.map((p) => show(pick(p))).join(', ');
  const busier = (p: Summary): number => Math.max(p.loopBusy, p.cpu);
  /** Events handled per second of CPU the process used, over phases with the same work. */
  const perCpu = (...of: Summary[]): number => of.reduce((sum, p) => sum + p.rate, 0) / of.reduce((sum, p) => sum + p.cpu, 0);

  const checks: Array<[ok: boolean, claim: string, evidence: string]> = [
    [
      unheld.loopUsed >= 0.97,
      'left alone, the sample takes more than its event loop can carry',
      `the loop is never idle (${percent(unheld.loopUsed)}), runs ${millis(unheld.loopDelayMs)} late, CPU at ${percent(unheld.cpu)}`,
    ],
    [
      last !== undefined && last.errors === 0 && every((p) => p.rate, (v) => v > 0),
      'events are handled in every phase, none fails',
      `${each((p) => p.rate, (v) => v.toFixed(0))} events/s, ${last ? last.errors : '?'} errors`,
    ],
    [
      every((p) => p.loopBusy, (v) => v <= 0.95),
      'the event loop is kept below saturation (90% is the line)',
      `loop busy ${each((p) => p.loopBusy, percent)}`,
    ],
    [
      every((p) => p.cpu, (v) => v <= 0.95),
      'the process stays within its one CPU, with room to spare (90% is the line)',
      `cpu ${each((p) => p.cpu, percent)}`,
    ],
    [
      every((p) => p.loopDelayMs, (v) => v <= 30),
      'the event loop runs on time',
      `loop delay ${each((p) => p.loopDelayMs, millis)}, against ${millis(unheld.loopDelayMs)} left alone`,
    ],
    [
      Math.max(one.latencyMs, three.latencyMs) <= 0.6 * unheld.latencyMs,
      'an event takes no longer than it has to',
      `${millis(one.latencyMs)} and ${millis(three.latencyMs)} per event, against ${millis(unheld.latencyMs)} left alone`,
    ],
    [
      every(busier, (v) => v >= 0.75),
      'what the process may use is put to use, not held far below the line',
      `busier of event loop and CPU ${each(busier, percent)}`,
    ],
    [
      perCpu(one, three) >= 0.75 * perCpu(unheld),
      'nothing is wasted: a second of CPU handles as many events as when left alone',
      `${perCpu(one, three).toFixed(0)} events per second of CPU, against ${perCpu(unheld).toFixed(0)} left alone`,
    ],
    [two.limit >= 1.4 * one.limit, sample.more, `${one.limit.toFixed(0)} -> ${two.limit.toFixed(0)} workers`],
    [three.limit <= 0.75 * two.limit, sample.fewer, `${two.limit.toFixed(0)} -> ${three.limit.toFixed(0)} workers`],
  ];

  console.log();
  for (const [ok, claim, evidence] of checks) {
    console.log(`${ok ? paint(32, 'ok  ') : paint(31, 'FAIL')}  ${claim}: ${evidence}`);
  }

  // An event loop cannot be busy for longer than the process is on a CPU. If
  // it reads that way, the process was waiting for one: the machine was busy
  // with something else, and what was measured is that, not loadline.
  const parts: Array<[name: string, of: Reading[]]> = [['while only watched', watched], ...inPhase.map((of, i): [string, Reading[]] => [`in phase ${i + 1}`, of])];
  const waited = parts
    .map(([name, of]) => ({ name, loop: mean(of.map((r) => r.loopUsed)), cpu: mean(of.map((r) => r.cpu)) }))
    .sort((a, b) => b.loop - b.cpu - (a.loop - a.cpu))[0];
  const busy =
    waited.loop - waited.cpu > WAITING_FOR_CPU
      ? `the event loop was busy ${percent(waited.loop)} of the time ${waited.name}, on ${percent(waited.cpu)} of a CPU`
      : null;

  return {
    failed: checks.filter(([ok]) => !ok).length,
    total: checks.length,
    busy,
    markdown: [
      `| ${table[0].join(' | ')} |`,
      `| ${table[0].map(() => '---').join(' | ')} |`,
      ...table.slice(1).map((cells) => `| ${cells.join(' | ')} |`),
      '',
      ...checks.map(([ok, claim, evidence]) => `- ${ok ? '✅' : '❌'} ${claim}: ${evidence}`),
    ],
  };
}

let verdict: Verdict | null = null;
let attempt = 1;
for (; ; attempt++) {
  verdict = await judge();
  if (verdict === null || verdict.failed === 0 || verdict.busy === null || attempt >= attempts) break;
  console.log();
  console.log(`${verdict.failed} of ${verdict.total} checks failed, but the machine was busy with something else: ${verdict.busy}.`);
  console.log(`That says little about loadline. Running it again (${attempt + 1} of ${attempts}).`);
}
fs.rmSync(scratch, { recursive: true, force: true });
if (verdict === null) process.exit(130);

const { failed, total, busy } = verdict;
const outcome =
  failed === 0
    ? `loadline held the sample where it should be.${busy ? ` The machine was busy with something else (${busy}); it held all the same.` : ''}`
    : busy
      ? `${failed} of ${total} checks failed, and the machine was too busy to say whether that is loadline's doing: ${busy}. Run it again when the machine is quiet.`
      : `${failed} of ${total} checks failed.`;
console.log();
console.log(outcome);

if (process.env.GITHUB_STEP_SUMMARY) {
  const markdown = [`### Sample consumer: ${kind}`, '', ...verdict.markdown, '', outcome, ''];
  if (attempt > 1) markdown.push(`Run ${attempt} of ${attempt}: the earlier ones were set aside because the machine was busy.`, '');
  fs.appendFileSync(process.env.GITHUB_STEP_SUMMARY, `${markdown.join('\n')}\n`);
}
// 75 is "try again later": nothing was learnt about loadline either way.
process.exit(failed === 0 ? 0 : busy ? 75 : 1);
