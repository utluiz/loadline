// Syntax-checks every JavaScript file of the SDK, the examples and the
// scripts, and every TypeScript example (which has to be syntax Node can run
// as it is), and makes sure the type declarations name what the SDK exports.
import { spawnSync } from 'node:child_process';
import { readdirSync, readFileSync, statSync } from 'node:fs';
import { createRequire } from 'node:module';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('..', import.meta.url));
const skip = new Set(['node_modules', 'target', 'dist', '.git']);

function* walk(dir) {
  for (const name of readdirSync(dir)) {
    if (skip.has(name)) continue;
    const path = join(dir, name);
    if (statSync(path).isDirectory()) yield* walk(path);
    else if (/\.(js|cjs|mjs|ts)$/.test(name) && !name.endsWith('.d.ts')) yield path;
  }
}

let failed = 0;
let checked = 0;
for (const dir of ['sdk/node', 'examples', 'scripts', 'packaging']) {
  let files;
  try {
    files = [...walk(join(root, dir))];
  } catch {
    continue;
  }
  for (const file of files) {
    checked++;
    const result = spawnSync(process.execPath, ['--check', file], { encoding: 'utf8' });
    if (result.status !== 0) {
      failed++;
      process.stderr.write(result.stderr);
    }
  }
}

// Every public function of the SDK is declared in its type declarations.
const require = createRequire(import.meta.url);
const sdk = require(join(root, 'sdk/node/lib/index.js'));
const names = new Set();
for (let object = sdk; object && object !== Object.prototype; object = Object.getPrototypeOf(object)) {
  for (const name of Object.getOwnPropertyNames(object)) {
    if (name.startsWith('_') || name === 'constructor') continue;
    let value;
    try {
      value = sdk[name];
    } catch {
      continue;
    }
    if (typeof value === 'function' && !(name in Function.prototype) && !(name in process)) names.add(name);
  }
}
const declarations = readFileSync(join(root, 'sdk/node/index.d.ts'), 'utf8');
for (const name of [...names].sort()) {
  if (!new RegExp(`\\b${name}\\b`).test(declarations)) {
    failed++;
    console.error(`sdk/node/index.d.ts does not declare \`${name}\``);
  }
}

console.log(`${checked} files checked, ${failed} problem${failed === 1 ? '' : 's'}`);
process.exit(failed === 0 ? 0 : 1);
