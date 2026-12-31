'use strict';

const assert = require('node:assert');
const { execFileSync } = require('node:child_process');
const test = require('node:test');
const { createRuntimeProbe, oldSpaceLimit } = require('../lib/runtime');

const MB = 1024 * 1024;

test('the heap limit is the old-space limit, not what V8 reserves in total', () => {
  // `--max-old-space-size=512` makes V8 report 704 MB.
  assert.strictEqual(oldSpaceLimit(704 * MB, ['--max-old-space-size=512'], ''), 512 * MB);
  assert.strictEqual(oldSpaceLimit(704 * MB, ['--max_old_space_size', '512'], ''), 512 * MB);
  assert.strictEqual(oldSpaceLimit(704 * MB, [], '--enable-source-maps --max-old-space-size=512'), 512 * MB);
  // The command line wins over NODE_OPTIONS.
  assert.strictEqual(oldSpaceLimit(448 * MB, ['--max-old-space-size=256'], '--max-old-space-size=512'), 256 * MB);
  // Nothing configured: V8's own figure is close enough.
  assert.strictEqual(oldSpaceLimit(4288 * MB, ['--inspect'], ''), 4288 * MB);
  assert.strictEqual(oldSpaceLimit(4288 * MB, ['--max-old-space-size=nope'], ''), 4288 * MB);
});

test('the heap reading follows what is held, not the garbage in between', () => {
  // In a process of its own with a small heap, as a service near its limit
  // has: V8 then collects for real instead of leaving garbage for later.
  const script = `
    const { createRuntimeProbe } = require(${JSON.stringify(require.resolve('../lib/runtime'))});
    const probe = createRuntimeProbe();
    const churn = (hold) => {
      const held = [];
      for (let i = 0; i < 300; i++) {
        // 2 MB on the JavaScript heap, most of it garbage a moment later.
        held.push(new Array(2 * 128 * 1024).fill(1.5));
        if (held.length > hold) held.shift();
      }
      return held;
    };
    let held = churn(40);
    const high = probe.sample(1000);
    held = null;
    held = churn(2);
    const low = probe.sample(1000);
    probe.stop();
    console.log(JSON.stringify({ high, low, held: held.length }));
  `;
  const out = execFileSync(process.execPath, ['--max-old-space-size=160', '-e', script], { encoding: 'utf8' });
  const { high, low } = JSON.parse(out);
  assert.strictEqual(high.heap_limit, 160 * MB);
  // 80 MB was held while 600 MB went through the heap.
  assert.ok(high.heap_used > 70 * MB && high.heap_used < 110 * MB, `held 80 MB, read ${high.heap_used / MB} MB`);
  assert.ok(low.heap_used < 30 * MB, `held 4 MB, read ${low.heap_used / MB} MB`);
  assert.ok(high.gc > 0 && high.gc <= 1);
});
