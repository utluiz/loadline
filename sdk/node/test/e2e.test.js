'use strict';

// Against the real agent. Skipped when the binary has not been built
// (`cargo build --release`), or point LOADLINE_BIN at one.

const test = require('node:test');
const assert = require('node:assert/strict');
const { spawn } = require('node:child_process');
const fs = require('node:fs');
const path = require('node:path');
const { Loadline } = require('../lib/core');
const { sleep, until, tempDir, freePort } = require('./helpers');

const root = path.resolve(__dirname, '..', '..', '..');
const binary = [
  process.env.LOADLINE_BIN,
  path.join(root, 'target', 'release', 'loadline'),
  path.join(root, 'target', 'debug', 'loadline'),
].find((candidate) => candidate && fs.existsSync(candidate));
const skip = binary ? false : 'loadline binary not built';

function launch(t, args, options = {}) {
  const child = spawn(binary, args, { stdio: ['ignore', 'pipe', 'pipe'], ...options });
  let output = '';
  child.stdout.on('data', (chunk) => { output += chunk; });
  child.stderr.on('data', (chunk) => { output += chunk; });
  const exited = new Promise((resolve) => child.once('exit', resolve));
  t.after(async () => {
    child.kill('SIGTERM');
    await exited;
  });
  return { child, exited, output: () => output };
}

async function status(port) {
  const response = await fetch(`http://127.0.0.1:${port}/status`);
  return response.json();
}

test('an agent hands the SDK its limit, and the limit holds', { skip }, async (t) => {
  const socket = path.join(tempDir(t), 'agent.sock');
  const admin = await freePort();
  launch(t, [
    'agent', '--socket', socket, '--admin', `127.0.0.1:${admin}`, '--state-file', 'off',
    '--initial-concurrency', '3', '--window', '50ms', '--name', 'e2e',
  ]);
  const loadline = new Loadline({ socket, spawn: false, holdMs: 200 });
  t.after(() => loadline.stop());
  const pool = loadline.pool('jobs', { profile: 'throughput' });
  await until(() => pool.limit === 3, 5000, 'limit from the agent');

  let running = 0;
  let peak = 0;
  await Promise.all(Array.from({ length: 12 }, () => pool.run(async () => {
    running++;
    peak = Math.max(peak, running);
    await sleep(40);
    running--;
  })));
  assert.equal(peak, 3);

  const doc = await until(async () => {
    const s = await status(admin);
    return s.pools[0] && s.pools[0].completed_total === 12 ? s : null;
  }, 5000, 'work to show up in the status');
  assert.equal(doc.name, 'e2e');
  assert.equal(doc.pools[0].name, 'jobs');
  assert.equal(doc.pools[0].profile, 'throughput');
  assert.equal(doc.pools[0].enforced_by, 'sdk');
  assert.equal(doc.clients.length, 1);
  assert.equal(doc.clients[0].pid, process.pid);
  assert.match(doc.clients[0].runtime, /^node /);
  assert.ok(doc.clients[0].heap > 0 && doc.clients[0].heap < 1);
});

test('the SDK starts an agent of its own when there is none', { skip }, async (t) => {
  const before = { bin: process.env.LOADLINE_BIN, socket: process.env.LOADLINE_SOCKET, admin: process.env.LOADLINE_ADMIN, state: process.env.LOADLINE_STATE_FILE };
  process.env.LOADLINE_BIN = binary;
  process.env.LOADLINE_ADMIN = 'off';
  process.env.LOADLINE_STATE_FILE = 'off';
  delete process.env.LOADLINE_SOCKET;
  const loadline = new Loadline({ profile: 'latency' });
  t.after(() => {
    loadline.stop();
    for (const [key, name] of [['bin', 'LOADLINE_BIN'], ['socket', 'LOADLINE_SOCKET'], ['admin', 'LOADLINE_ADMIN'], ['state', 'LOADLINE_STATE_FILE']]) {
      if (before[key] === undefined) delete process.env[name];
      else process.env[name] = before[key];
    }
  });
  loadline.start();
  await until(() => loadline.connected, 5000, 'connection to the started agent');
  assert.equal(process.env.LOADLINE_SOCKET, loadline.socket);
  await until(() => loadline.welcome, 2000, 'welcome');
  assert.equal(loadline.welcome.profile, 'latency');
  const { child } = loadline.agent;
  loadline.stop();
  await until(() => child.exitCode !== null || child.signalCode !== null, 5000, 'agent to stop with the SDK');
});

test('loadline run starts workers, loads the SDK into them and proxies to them', { skip }, async (t) => {
  // A service directory that has the SDK installed.
  const dir = tempDir(t);
  fs.mkdirSync(path.join(dir, 'node_modules', '@loadline'), { recursive: true });
  fs.symlinkSync(path.resolve(__dirname, '..'), path.join(dir, 'node_modules', '@loadline', 'node'), 'dir');
  fs.copyFileSync(path.join(__dirname, 'fixtures', 'server.js'), path.join(dir, 'server.js'));
  const [port, admin] = [await freePort(), await freePort()];
  const run = launch(t, [
    'run', '--listen', `127.0.0.1:${port}`, '--admin', `127.0.0.1:${admin}`, '--workers', '2',
    '--state-file', 'off', '--socket', path.join(dir, 'l.sock'), '--grace', '2s', '--name', 'e2e-run',
    '--', process.execPath, 'server.js',
  ], { cwd: dir, env: { ...process.env, NODE_OPTIONS: '', DELAY_MS: '20' } });

  const base = `http://127.0.0.1:${port}`;
  await until(async () => {
    try {
      return (await fetch(`${base}/__loadline/health`)).status === 200;
    } catch {
      return false;
    }
  }, 15000, `workers to be ready\n${run.output()}`);
  await until(async () => (await status(admin)).workers.filter((w) => w.state === 'ready').length === 2, 10000, 'both workers');

  const bodies = await Promise.all(Array.from({ length: 20 }, async (_, i) => (await fetch(`${base}/item/${i}`)).json()));
  assert.equal(new Set(bodies.map((b) => b.pid)).size, 2, 'both workers served requests');
  assert.deepEqual(new Set(bodies.map((b) => b.worker)), new Set(['0', '1']));
  assert.equal(bodies[7].url, '/item/7');

  const doc = await until(async () => {
    const s = await status(admin);
    const reporting = s.clients.length === 2 && s.clients.every((c) => c.heap > 0);
    return reporting && s.pools[0].completed_total >= 20 ? s : null;
  }, 5000, `SDKs to connect and report\n${run.output()}`);
  assert.equal(doc.mode, 'run');
  assert.equal(doc.pools[0].name, 'http');
  assert.equal(doc.pools[0].enforced_by, 'proxy');
  // The SDK inside each worker reports runtime health but leaves the
  // limiting to the proxy.
  assert.deepEqual(doc.clients.map((c) => c.pools), [[], []]);
  assert.ok(doc.clients.every((c) => /^node /.test(c.runtime) && c.heap < 1));
  assert.deepEqual(new Set(doc.clients.map((c) => c.pid)), new Set(bodies.map((b) => b.pid)));

  const metrics = await (await fetch(`http://127.0.0.1:${admin}/metrics`)).text();
  assert.match(metrics, /loadline_completed_total\{pool="http"\} \d+/);
  assert.match(metrics, /loadline_workers 2/);

  run.child.kill('SIGTERM');
  assert.equal(await run.exited, 0);
  assert.equal(fs.existsSync(path.join(dir, 'l.sock')), false, 'socket removed on exit');
});
