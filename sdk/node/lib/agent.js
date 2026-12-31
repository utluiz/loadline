'use strict';

// Used when the service is not started through `loadline run` and no agent
// is running next to it: the SDK starts one for itself.

const { spawn } = require('node:child_process');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');

/** Where the loadline binary is, or `null`. */
function findBinary() {
  if (process.env.LOADLINE_BIN) return process.env.LOADLINE_BIN;
  try {
    // Platform packages, one per operating system and CPU.
    return require.resolve(`@loadline/${process.platform}-${process.arch}/bin/loadline`);
  } catch {
    // Not installed that way.
  }
  for (const dir of (process.env.PATH || '').split(path.delimiter)) {
    if (!dir) continue;
    const candidate = path.join(dir, 'loadline');
    try {
      fs.accessSync(candidate, fs.constants.X_OK);
      return candidate;
    } catch {
      // Keep looking.
    }
  }
  return null;
}

/** Starts an agent for this process and the processes it starts. */
function spawnAgent(options, log) {
  const binary = findBinary();
  if (!binary) {
    log('no loadline binary found (LOADLINE_BIN, PATH): nothing will be limited');
    return null;
  }
  const socket = path.join(os.tmpdir(), `loadline-${process.pid}.sock`);
  const args = ['agent', '--socket', socket, '--exit-with-parent'];
  if (options.profile) args.push('--profile', options.profile);
  if (options.name) args.push('--name', options.name);
  let child;
  try {
    child = spawn(binary, args, { stdio: ['ignore', 'inherit', 'inherit'] });
  } catch (error) {
    log(`cannot start ${binary}: ${error.message}`);
    return null;
  }
  child.on('error', (error) => log(`cannot start ${binary}: ${error.message}`));
  child.unref();
  // Processes started from here (cluster workers, forks) share this agent.
  process.env.LOADLINE_SOCKET = socket;
  const stop = () => {
    try {
      child.kill('SIGTERM');
    } catch {
      // Already gone.
    }
  };
  process.once('exit', stop);
  return { socket, child, stop };
}

module.exports = { findBinary, spawnAgent };
