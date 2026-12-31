// Regenerates the terminal screenshots in docs/assets from real output: each
// one is a command that is run here, now, and drawn as it printed.
//
//   node scripts/screenshots.mjs                # the quick ones: simulate, status
//   node scripts/screenshots.mjs demo           # the two real overload runs (4 minutes)
//   node scripts/screenshots.mjs simulate status demo
//   node scripts/screenshots.mjs --redraw       # draw the pictures again from their transcripts
//
// Every picture is written next to its transcript (`.txt`), which is what a
// screen reader, a search engine or a diff should be given instead.
//
// Needs the release binary: `mise run build`.

import { execFile, spawn } from 'node:child_process';
import { existsSync, mkdirSync, readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import net from 'node:net';
import os from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';

const root = fileURLToPath(new URL('..', import.meta.url));
const out = join(root, 'docs/assets');
const binary = process.env.LOADLINE_BIN || join(root, 'target/release/loadline');
const run = promisify(execFile);
const require = createRequire(import.meta.url);
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

// -- drawing ---------------------------------------------------------------

const COLORS = { bg: '#0d1117', bar: '#161b22', text: '#c9d1d9', dim: '#8b949e', green: '#3fb950', red: '#f85149', amber: '#d29922', blue: '#58a6ff' };
const CHAR = 8.43; // width of a character of the 14px monospace font
const LINE = 20;
const COLUMNS = 122; // the widest table that is printed; prose longer than this is wrapped

const escape = (text) => text.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;');

/** Which colour a whole line is drawn in. Output is not parsed further than this. */
function tone(line) {
  if (line.startsWith('$ ')) return COLORS.blue;
  if (/^(---|===|\s*#)/.test(line) || line.trim() === '') return COLORS.dim;
  if (/^\s*(t\s|time\s|pool\s|worker\s)/i.test(line)) return COLORS.dim;
  if (/^(ok\b|in charge|with loadline)/i.test(line)) return COLORS.green;
  if (/^(FAIL\b|watching only|without loadline)/i.test(line)) return COLORS.amber;
  return COLORS.text;
}

/** A line of prose that is too long for the window, as several. */
function wrap(line) {
  const parts = [];
  let rest = line;
  while (rest.length > COLUMNS) {
    const at = rest.lastIndexOf(' ', COLUMNS);
    if (at <= 0) break;
    parts.push(rest.slice(0, at));
    rest = rest.slice(at + 1);
  }
  return [...parts, rest];
}

/**
 * A terminal window with `lines` in it, as an SVG document. Spacing is kept
 * twice over, on every line: browsers follow `white-space` (and reset it on
 * each <text>, so a group cannot set it), other renderers `xml:space`.
 */
function terminal(title, printed) {
  const lines = printed.flatMap(wrap);
  const columns = Math.max(60, ...lines.map((line) => line.length));
  const width = Math.ceil(columns * CHAR) + 48;
  const height = lines.length * LINE + 76;
  const rows = lines
    .map((line, i) => `<text x="24" y="${64 + i * LINE}" fill="${tone(line)}" xml:space="preserve" style="white-space:pre">${escape(line) || ' '}</text>`)
    .join('\n    ');
  return `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" viewBox="0 0 ${width} ${height}" role="img" aria-label="${escape(title)}">
  <title>${escape(title)}</title>
  <rect width="${width}" height="${height}" rx="10" fill="${COLORS.bg}"/>
  <path d="M0 10a10 10 0 0 1 10-10h${width - 20}a10 10 0 0 1 10 10v26H0z" fill="${COLORS.bar}"/>
  <circle cx="20" cy="18" r="6" fill="#f85149"/><circle cx="40" cy="18" r="6" fill="#d29922"/><circle cx="60" cy="18" r="6" fill="#3fb950"/>
  <text x="${width / 2}" y="23" fill="${COLORS.dim}" font-family="-apple-system, 'Segoe UI', Helvetica, Arial, sans-serif" font-size="13" text-anchor="middle">${escape(title)}</text>
  <g font-family="ui-monospace, SFMono-Regular, 'SF Mono', Menlo, Consolas, 'Liberation Mono', monospace" font-size="14">
    ${rows}
  </g>
</svg>
`;
}

function save(name, title, command, output) {
  const lines = [`$ ${command}`, ...output.replace(/\s+$/, '').split('\n')];
  mkdirSync(out, { recursive: true });
  writeFileSync(join(out, `${name}.svg`), terminal(title, lines));
  writeFileSync(join(out, `${name}.txt`), `${lines.join('\n')}\n`);
  console.log(`docs/assets/${name}.svg  (${lines.length} lines)`);
}

/** Draws every picture again from its transcript, without running anything. */
function redraw() {
  for (const file of readdirSync(out).filter((name) => name.endsWith('.txt')).sort()) {
    const lines = readFileSync(join(out, file), 'utf8').replace(/\s+$/, '').split('\n');
    const name = file.slice(0, -'.txt'.length);
    writeFileSync(join(out, `${name}.svg`), terminal(lines[0].replace(/^\$ /, ''), lines));
    console.log(`docs/assets/${name}.svg  (redrawn from ${file})`);
  }
}

// -- what is run -----------------------------------------------------------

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

async function simulate() {
  const { stdout } = await run(binary, ['simulate', 'overload']);
  save('simulate', 'loadline simulate overload', 'loadline simulate overload', stdout);
}

/** `loadline status` of a real service, while it is being overloaded. */
async function status() {
  const loadgen = require(join(root, 'examples/loadgen.js'));
  const [port, admin] = [await freePort(), await freePort()];
  const socket = join(os.tmpdir(), `loadline-shot-${process.pid}.sock`);
  const child = spawn(
    binary,
    [
      'run', '--listen', `127.0.0.1:${port}`, '--admin', `127.0.0.1:${admin}`, '--workers', '2', '--name', 'orders',
      '--profile', 'latency', '--state-file', 'off', '--socket', socket, '--quiet', '--grace', '1s',
      '--', process.execPath, join(root, 'examples/server.js'),
    ],
    {
      env: { ...process.env, CPU_MS: '5', WAIT_MS: '20', LOADLINE_NODE_REGISTER: join(root, 'sdk/node/register.js') },
      stdio: 'ignore',
    },
  );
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
    // Normal traffic, then twice what the two workers can serve.
    const load = loadgen.run({ url: `http://127.0.0.1:${port}/`, phases: loadgen.parsePhases('6:150,14:800') });
    await sleep(16000);
    const { stdout } = await run(binary, ['status', '--admin', `127.0.0.1:${admin}`]);
    await load;
    save('status', 'loadline status', 'loadline status', stdout);
  } finally {
    child.kill('SIGTERM');
    await exited;
  }
}

async function demo() {
  for (const scenario of ['latency', 'memory']) {
    const { stdout } = await run(process.execPath, [join(root, 'examples/demo.js'), scenario], { maxBuffer: 1 << 24 });
    save(`demo-${scenario}`, `node examples/demo.js ${scenario}`, `node examples/demo.js ${scenario}`, stdout);
  }
}

const shots = { simulate, status, demo };
const wanted = process.argv.slice(2);
if (wanted.includes('--redraw')) {
  redraw();
  process.exit(0);
}
const unknown = wanted.find((name) => !shots[name]);
if (unknown) {
  console.error(`unknown screenshot "${unknown}" (${Object.keys(shots).join(', ')})`);
  process.exit(2);
}
if (!existsSync(binary)) {
  console.error(`${binary} not found: run "mise run build" first, or set LOADLINE_BIN`);
  process.exit(2);
}
for (const name of wanted.length > 0 ? wanted : ['simulate', 'status']) await shots[name]();
