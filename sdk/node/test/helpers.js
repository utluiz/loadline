'use strict';

const fs = require('node:fs');
const net = require('node:net');
const os = require('node:os');
const path = require('node:path');

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/** Waits until `condition()` is truthy. */
async function until(condition, ms = 3000, what = 'condition') {
  const deadline = Date.now() + ms;
  for (;;) {
    const value = await condition();
    if (value) return value;
    if (Date.now() > deadline) throw new Error(`timed out waiting for ${what}`);
    await sleep(10);
  }
}

function tempDir(t) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'll-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  return dir;
}

/** A port nothing listens on right now. */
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

/** Stands in for the agent: records what the SDK sends, sends what the test says. */
function fakeAgent(t, onConnection) {
  const socketPath = path.join(tempDir(t), 'agent.sock');
  const agent = { socketPath, received: [], sockets: new Set(), server: null };
  agent.listen = () =>
    new Promise((resolve) => {
      agent.server = net.createServer((socket) => {
        agent.sockets.add(socket);
        socket.setEncoding('utf8');
        let buffer = '';
        socket.on('data', (chunk) => {
          buffer += chunk;
          let end;
          while ((end = buffer.indexOf('\n')) >= 0) {
            agent.received.push(JSON.parse(buffer.slice(0, end)));
            buffer = buffer.slice(end + 1);
          }
        });
        socket.on('close', () => agent.sockets.delete(socket));
        socket.on('error', () => {});
        if (onConnection) onConnection(socket);
      });
      agent.server.listen(socketPath, resolve);
    });
  agent.send = (message) => {
    for (const socket of agent.sockets) socket.write(JSON.stringify(message) + '\n');
  };
  agent.close = () =>
    new Promise((resolve) => {
      for (const socket of agent.sockets) socket.destroy();
      if (!agent.server) return resolve();
      agent.server.close(() => resolve());
      agent.server = null;
    });
  agent.of = (type) => agent.received.filter((m) => m.t === type);
  t.after(() => agent.close());
  return agent;
}

module.exports = { sleep, until, tempDir, freePort, fakeAgent };
