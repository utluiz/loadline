'use strict';

// Runs the same overload against the same service twice: once with loadline
// only watching (`--observe-only`), once with it in charge.
//
//   cargo build --release
//   node examples/demo.js                    # more traffic than the CPU can serve
//   node examples/demo.js memory             # requests that hold memory
//   node examples/demo.js latency latency    # same, with another profile
//   node examples/demo.js memory --assert    # exit 1 unless loadline made the difference
//
// Both runs use `loadline run` with two workers, so the only difference
// between them is whether the limit is enforced.

const { spawn } = require('node:child_process');
const fs = require('node:fs');
const net = require('node:net');
const os = require('node:os');
const path = require('node:path');
const loadgen = require('./loadgen');

const root = path.resolve(__dirname, '..');
const binary = process.env.LOADLINE_BIN || path.join(root, 'target', 'release', 'loadline');

const SCENARIOS = {
  latency: {
    about: 'Two workers that each handle about 200 requests/s. 150/s for 10 s, 800/s (twice the capacity) for 30 s, 150/s for 15 s. Clients give up after 1 s.',
    env: { CPU_MS: '5', WAIT_MS: '20' },
    phases: '10:150,30:800,15:150',
    node: [],
  },
  memory: {
    about: 'The same service and traffic, but every request in flight holds about 4 MB and each worker has a 64 MB heap. The loadline SDK is preloaded into the workers, so their heap is visible.',
    env: { CPU_MS: '5', WAIT_MS: '20', HOLD_KB: '4096', LOADLINE_NODE_REGISTER: path.join(root, 'sdk', 'node', 'register.js') },
    phases: '10:150,30:800,15:150',
    node: ['--max-old-space-size=64'],
    inject: true,
  },
};

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

function freePort() {
  return new Promise((resolve, reject) => {
    const server = net.createServer();
    server.once('error', reject);
    server.listen(0, '127.0.0.1', () => {
      const { port } = server.address();
      server.close(() => resolve(port));
    });
  });
}

async function trial(scenario, profile, protect) {
  const [port, admin] = [await freePort(), await freePort()];
  const socket = path.join(os.tmpdir(), `loadline-demo-${process.pid}.sock`);
  const args = [
    'run', '--listen', `127.0.0.1:${port}`, '--admin', `127.0.0.1:${admin}`, '--workers', '2',
    '--profile', profile, '--state-file', 'off', '--socket', socket, '--quiet', '--grace', '1s',
  ];
  if (!scenario.inject) args.push('--no-inject');
  if (!protect) args.push('--observe-only');
  args.push('--', process.execPath, ...scenario.node, path.join(__dirname, 'server.js'));
  const child = spawn(binary, args, { env: { ...process.env, ...scenario.env }, stdio: ['ignore', 'ignore', 'ignore'] });
  const exited = new Promise((resolve) => child.once('exit', resolve));
  try {
    for (let i = 0; ; i++) {
      try {
        const doc = await (await fetch(`http://127.0.0.1:${admin}/status`)).json();
        if (doc.workers.filter((w) => w.state === 'ready').length === 2) break;
      } catch {
        // Not up yet.
      }
      if (i > 200) throw new Error('loadline did not start');
      await sleep(50);
    }
    // What loadline reports while the load runs, for the last two columns.
    let latest = null;
    const poll = setInterval(async () => {
      try {
        latest = await (await fetch(`http://127.0.0.1:${admin}/status`)).json();
      } catch {
        // Missed one.
      }
    }, 250);
    const state = () => {
      const pool = latest && latest.pools.find((p) => p.name === 'http');
      if (!pool) return '';
      const limit = pool.limit == null ? 'none' : String(pool.limit);
      return `${limit.padStart(7)}${pool.load_factor.toFixed(2).padStart(7)}`;
    };
    console.log(`${loadgen.header()}  limit   load`);
    let totals;
    try {
      totals = await loadgen.run({
        url: `http://127.0.0.1:${port}/`,
        phases: loadgen.parsePhases(scenario.phases),
        intervalSeconds: Number(process.env.INTERVAL || 5),
        onInterval: (row) => console.log(loadgen.format(row) + state()),
      });
    } finally {
      clearInterval(poll);
    }
    const doc = await (await fetch(`http://127.0.0.1:${admin}/status`)).json();
    return { totals, doc };
  } finally {
    child.kill('SIGTERM');
    await exited;
  }
}

function summary(label, { totals, doc }) {
  const restarts = doc.workers.reduce((sum, w) => sum + w.restarts, 0);
  return `${label.padEnd(18)} answered in time ${String(totals.ok).padStart(6)} of ${totals.sent}   turned away ${String(totals.shed).padStart(6)}   failed ${String(totals.failed).padStart(6)}   p99 ${totals.p99.toFixed(0).padStart(4)} ms   worker crashes ${restarts}`;
}

// What `--assert` holds loadline to. The bounds are loose on purpose: this
// runs on shared CI machines, and it is there to catch loadline not
// protecting at all, not to measure by how much.
function verdict(name, watched, guarded) {
  const crashes = (run) => run.doc.workers.reduce((sum, w) => sum + w.restarts, 0);
  const sent = guarded.totals.sent;
  const checks = [
    ['the overload was real: unprotected, requests failed', watched.totals.failed > 0.05 * watched.totals.sent],
    ['in charge, loadline turned requests away', guarded.totals.shed > 0],
    ['in charge, almost nothing failed', guarded.totals.failed <= Math.max(0.02 * sent, 0.1 * watched.totals.failed)],
  ];
  if (name === 'memory') {
    // This cliff is closer than one control window, so the first workers
    // can be lost before any signal says so. What loadline is held to is
    // that it learns from that and the crashes stop.
    checks.push(['unprotected, workers kept running out of memory', crashes(watched) > 3]);
    checks.push(['in charge, the crashes stopped (at most a third as many)', crashes(guarded) * 3 <= crashes(watched)]);
    checks.push(['in charge, more requests were answered in time', guarded.totals.ok > watched.totals.ok]);
  } else {
    checks.push(['in charge, no worker crashed', crashes(guarded) === 0]);
    checks.push(['in charge, at least half as many requests were answered in time', guarded.totals.ok >= 0.5 * watched.totals.ok]);
  }
  console.log('');
  for (const [what, passed] of checks) console.log(`${passed ? 'ok  ' : 'FAIL'}  ${what}`);
  return checks.every(([, passed]) => passed);
}

async function main() {
  const flags = process.argv.slice(2).filter((arg) => arg.startsWith('--'));
  const words = process.argv.slice(2).filter((arg) => !arg.startsWith('--'));
  const unknown = flags.find((flag) => flag !== '--assert');
  if (unknown) {
    console.error(`unknown option ${unknown} (--assert)`);
    process.exit(2);
  }
  const name = words[0] || 'latency';
  const scenario = SCENARIOS[name];
  if (!scenario) {
    console.error(`unknown scenario "${name}" (${Object.keys(SCENARIOS).join(', ')})`);
    process.exit(2);
  }
  if (!fs.existsSync(binary)) {
    console.error(`${binary} not found: run "cargo build --release" first, or set LOADLINE_BIN`);
    process.exit(2);
  }
  const profile = words[1] || 'balanced';
  console.log(`${name} (profile ${profile}): ${scenario.about}\n`);
  console.log('--- loadline watching only (--observe-only) ---');
  const watched = await trial(scenario, profile, false);
  console.log('\n--- loadline in charge ---');
  const guarded = await trial(scenario, profile, true);
  console.log('');
  console.log(summary('watching only', watched));
  console.log(summary('in charge', guarded));
  const events = guarded.doc.events.slice(0, 8).map((e) => `  ${e.event}`);
  if (events.length > 0) console.log(`\nWhat loadline did:\n${events.join('\n')}`);
  if (flags.includes('--assert') && !verdict(name, watched, guarded)) process.exitCode = 1;
}

main().catch((error) => {
  console.error(error);
  process.exit(1);
});
