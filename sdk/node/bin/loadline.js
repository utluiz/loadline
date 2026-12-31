#!/usr/bin/env node
'use strict';

// `npx loadline ...`: runs the loadline binary that came with this package
// for the platform at hand. Signals and the exit status pass straight through,
// so `loadline run -- node server.js` behaves as if the binary had been
// called directly. In a container image, calling the binary directly saves
// this one extra process: `loadline which` prints its path.

const { spawn } = require('node:child_process');
const { findBinary } = require('../lib/agent');

const binary = findBinary();
if (!binary) {
  console.error(
    `loadline: no binary for ${process.platform}-${process.arch}. ` +
      'Install without --no-optional / --omit=optional, put `loadline` on the PATH, or set LOADLINE_BIN.',
  );
  process.exit(127);
}

const args = process.argv.slice(2);
if (args[0] === 'which') {
  console.log(binary);
  process.exit(0);
}

const child = spawn(binary, args, { stdio: 'inherit' });
for (const signal of ['SIGINT', 'SIGTERM', 'SIGHUP', 'SIGQUIT', 'SIGUSR1', 'SIGUSR2']) {
  process.on(signal, () => {
    try {
      child.kill(signal);
    } catch {
      // Already gone.
    }
  });
}
child.on('error', (error) => {
  console.error(`loadline: cannot run ${binary}: ${error.message}`);
  process.exit(126);
});
child.on('exit', (code, signal) => {
  if (signal) {
    // Die of the same signal, so that the caller sees what happened.
    process.removeAllListeners(signal);
    process.kill(process.pid, signal);
  } else {
    process.exit(code === null ? 1 : code);
  }
});
